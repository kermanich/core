//! A machine that others reach, and one that joins them.
use crate::{Done, ETC, LIB, LOGIN, SEAL, Setup, files::*};
use kermanich_courier::bootstrap::{CLUSTER_NAME, Cluster};
use kermanich_model::Value;
use kermanich_proto::{
    Fault,
    cluster::{MemberToken, MemberView},
    mode::Says,
    wire,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket},
    path::Path,
    process::Command,
    time::Duration,
};
use zeroize::Zeroizing;

pub(crate) const CERTIFICATE: &str = "/etc/openbao/members.pem";
/// Signs what this installation tells others. 32 random bytes, the same on every member, because others
/// know one key for the whole installation.
pub(crate) const STATE: &str = "/var/lib/kermanich/state.key";
pub(crate) const KEY: &str = "/etc/openbao/members.key";
const MEMBERS: u16 = 14611;

/// What `member.yaml` says. The core reads `name` and `address` from it.
pub struct Here {
    pub name: String,
    pub address: Ipv4Addr,
    /// Name of this machine's OpenBao among the others. Never changes.
    pub openbao: String,
    /// Where OpenBao found the others when it was new. Empty on the first machine.
    pub friends: Vec<Ipv4Addr>,
}
/// Members whose OpenBao takes no connection from here. `None`: only root can know who they are.
pub fn silent() -> Option<Vec<Ipv4Addr>> {
    let here = Here::read().ok()??;
    let all = std::fs::read("/var/lib/kermanich-node/cores").ok()?;
    let all: Vec<kermanich_proto::join::CoreAt> = serde_json::from_slice(&all).ok()?;
    Some(without_answer(all.iter().map(|c| c.address.ip()), here.address, PORT, Duration::from_secs(1)))
}
/// Where OpenBao members talk to each other.
const PORT: u16 = 8201;
fn without_answer(
    all: impl Iterator<Item = std::net::IpAddr>,
    here: Ipv4Addr,
    port: u16,
    limit: Duration,
) -> Vec<Ipv4Addr> {
    let others = all.filter_map(|a| match a {
        std::net::IpAddr::V4(a) if a != here => Some(a),
        _ => None,
    });
    others.filter(|a| std::net::TcpStream::connect_timeout(&(*a, port).into(), limit).is_err()).collect()
}
pub(crate) async fn all(core: &Path) -> Result<Vec<MemberView>, Fault> {
    use kermanich_proto::{
        client::{Reply, Request},
        cluster::{ClusterReply, ClusterRequest},
    };
    let ask = wire::call::<_, Reply>(core, &Request::Cluster(ClusterRequest::Members));
    match tokio::time::timeout(Duration::from_secs(10), ask).await {
        Ok(Ok(Reply::Cluster(ClusterReply::Members(all)))) => Ok(all),
        _ => Err(crate::fault("the core does not know the members of the store")),
    }
}
/// The first machine becomes a node when its agent calls for the first time. Until then an upgrade would find no machine.
/// `alone`: no other core can be meant, so one that does not answer is not ready either.
pub(crate) async fn has_a_node(core: &Path, alone: bool) -> Done {
    use kermanich_proto::{
        client::{Reply, Request},
        cluster::{ClusterReply, ClusterRequest},
    };
    let ask = wire::call::<_, Reply>(core, &Request::Cluster(ClusterRequest::Nodes));
    let nodes = match tokio::time::timeout(Duration::from_secs(10), ask).await {
        Ok(Ok(Reply::Cluster(ClusterReply::Nodes(all)))) => Some(all.len()),
        _ => None,
    };
    match is_there(nodes, alone) {
        true => Ok(()),
        false => Err(crate::fault("the agent of this machine has not called the core yet")),
    }
}
fn is_there(nodes: Option<usize>, alone: bool) -> bool {
    nodes.map_or(!alone, |n| n > 0)
}
fn heard(all: &[MemberView], name: &str) -> bool {
    all.iter().any(|m| m.leads) && all.iter().any(|m| m.name == name && m.applied.is_some_and(|a| a.1 < 5000))
}
impl Here {
    /// A machine that was alone is `local` in its store until the core has started with the address and leads. Until
    /// then a token for others would name nobody.
    pub(crate) async fn is_placed(&self, core: &Path) -> Done {
        match alone_without_address(&all(core).await?) {
            true => Err(crate::fault("the store does not have the address of this machine")),
            false => Ok(()),
        }
    }
    /// A new member is ready when the one that leads hears it. It may still have to copy a lot.
    pub(crate) async fn is_heard(&self, core: &Path) -> Done {
        match heard(&all(core).await?, &self.name) {
            true => Ok(()),
            false => Err(crate::fault("the other members do not hear the store of this machine")),
        }
    }
    pub fn cluster(&self) -> Cluster<'_> {
        let Here { address, openbao, friends, .. } = self;
        Cluster { node: openbao, address: *address, join: friends, certificate: CERTIFICATE, key: KEY }
    }
    pub(crate) fn read() -> Result<Option<Here>, Fault> {
        let path = Path::new(ETC).join("member.yaml");
        let Some(text) = read_if_there(&path)? else { return Ok(None) };
        let name = path.display().to_string();
        let wrong = |what: &str| crate::fault(format!("{name}: `{what}` is missing or wrong"));
        let docs = kermanich_file::parse(&name, &text).map_err(|e| crate::fault(e.to_string()))?;
        let get = |k: &str| {
            let found = docs.first().and_then(|d| d.value.get(k)).and_then(Value::as_text);
            found.filter(|s| !s.is_empty()).map(str::to_owned).ok_or_else(|| wrong(k))
        };
        let address = get("address")?;
        let address =
            address.split(':').next().and_then(|a| a.parse().ok()).ok_or_else(|| wrong("address"))?;
        let friends = match docs.first().and_then(|d| d.value.get("openbaoFriends")) {
            None => vec![],
            Some(v) => {
                let l = v.as_text().ok_or_else(|| wrong("openbaoFriends"))?;
                l.split(' ')
                    .map(|a| a.parse())
                    .collect::<Result<_, _>>()
                    .map_err(|_| wrong("openbaoFriends"))?
            }
        };
        Ok(Some(Here { name: get("name")?, address, openbao: get("openbao")?, friends }))
    }
    fn text(&self) -> String {
        let Here { name, address, openbao, friends } = self;
        let friends: Vec<String> = friends.iter().map(Ipv4Addr::to_string).collect();
        let friends = match friends.is_empty() {
            true => String::new(),
            false => format!("openbaoFriends: \"{}\"\n", friends.join(" ")),
        };
        format!(
            "# Written by `kermanich setup`. Others know this machine by these names and by this address.\n\
             name: {name}\naddress: \"{address}:{MEMBERS}\"\nopenbao: \"{openbao}\"\n{friends}"
        )
    }
}

/// Everything that a new member cannot make itself. Whoever has it and a disk can read every secret.
#[derive(Serialize, Deserialize)]
pub(crate) struct Kit {
    pub(crate) installation: String,
    /// `test`, or empty.
    #[serde(default)]
    mode: String,
    seal: Zeroizing<Vec<u8>>,
    login: Zeroizing<Vec<u8>>,
    certificate: String,
    key: Zeroizing<String>,
    state: Zeroizing<Vec<u8>>,
    /// `backup.yaml`, so that backups go on when this member leads.
    #[serde(default)]
    backup: String,
    /// `backup-old.yaml`.
    #[serde(default)]
    old_backup: String,
    /// `sources.yaml` and others. The member that leads goes by its own, so all need the same.
    #[serde(default)]
    files: BTreeMap<String, String>,
}
/// Each with the group that reads it.
const SAME: [(&str, &str); 3] =
    [("sources.yaml", "kermanich"), ("state.yaml", "kermanich"), ("accounts.yaml", "kermanich-broker")];
/// With what proves to AWS who we are. Any member may lead, and then its broker needs it.
const AWS: &str = "aws";
pub fn installation() -> Result<(String, String), Fault> {
    let path = format!("{ETC}/installation.yaml");
    let text = fs::read(&path).map_err(|e| crate::fault(format!("{path}: {e}")))?;
    let docs = kermanich_file::parse(&path, &text).map_err(|e| crate::fault(e.to_string()))?;
    let get = |k: &str| docs.first().and_then(|d| d.value.get(k)).and_then(Value::as_text).map(str::to_owned);
    get("installation").zip(get("node.name")).ok_or_else(|| crate::fault(format!("{path} is incomplete")))
}
pub(crate) fn mode() -> Result<Says, Fault> {
    let path = format!("{ETC}/installation.yaml");
    let text = fs::read(&path).map_err(|e| crate::fault(format!("{path}: {e}")))?;
    let docs = kermanich_file::parse(&path, &text).map_err(|e| crate::fault(e.to_string()))?;
    match docs.first().map_or(Says::Production, |d| Says::of_file(&d.value)) {
        Says::Unclear(why) => {
            Err(crate::fault(format!("{path}: {why}")).fix("bring the file back from a backup"))
        }
        clear => Ok(clear),
    }
}
const BEGIN_AGAIN: &str =
    "take kermanich off this machine with `sudo kermanich uninstall`, and join with a new token";
/// Before any key of theirs is written down here.
pub(crate) fn same_mode(here: &Says, others: &Says) -> Result<(), &'static str> {
    match here.is_test() == others.is_test() && !matches!(others, Says::Unclear(_)) {
        true => Ok(()),
        false => Err("the others and this machine do not agree whether this installation is for tests"),
    }
}
/// What the kit says about the installation that this machine joins.
pub(crate) fn mode_of_kit(path: &Path) -> Result<Says, Fault> {
    let at = |e: &dyn std::fmt::Display| crate::fault(format!("{}: {e}", path.display()));
    let kit = Zeroizing::new(fs::read(path).map_err(|e| at(&e))?);
    let kit: Kit = serde_json::from_slice(&kit).map_err(|_| at(&"this is no kit"))?;
    Ok(Says::of_word(&kit.mode))
}
/// `kermanich member kit <file>`, as root on a member.
pub fn write_kit(to: &Path) -> Done {
    write(to, &pack()?, "root", "root", 0o600).map(|_| ())
}
/// Reads all keys that a new member needs, as root on a member.
pub fn pack() -> Result<Zeroizing<Vec<u8>>, Fault> {
    let read = |p: &str| {
        fs::read(p).map_err(|e| {
            crate::fault(format!("{p}: {e}")).fix("sudo, on a machine that was set up with `--address`")
        })
    };
    let text = |p: &str| String::from_utf8(read(p)?).map_err(|_| crate::fault(format!("{p} is damaged")));
    if !Path::new(STATE).exists() {
        // The core makes it at its next start as leader, and then it would be too late for the kit.
        let seed = kermanich_proto::tls::SecretKey::fresh().seed();
        write(Path::new(STATE), &*seed, "kermanich", "kermanich", 0o600)?;
    }
    let mut files = BTreeMap::new();
    let mut names: Vec<String> = SAME.iter().map(|f| f.0.to_owned()).collect();
    if Path::new(ETC).join(AWS).is_dir() {
        crate::backup::below(Path::new(ETC), AWS, &mut names)?;
    }
    for f in names {
        if let Some(b) = read_if_there(&Path::new(ETC).join(&f))? {
            let text = String::from_utf8(b).map_err(|_| crate::fault(format!("{f} is no text")))?;
            files.insert(f, text);
        }
    }
    let kit = Kit {
        files,
        installation: installation()?.0,
        mode: mode()?.word().into(),
        seal: Zeroizing::new(read(SEAL)?),
        login: Zeroizing::new(read(LOGIN)?),
        certificate: text(CERTIFICATE)?,
        key: Zeroizing::new(text(KEY)?),
        state: Zeroizing::new(read(STATE)?),
        backup: crate::backup::config()?.map_or_else(String::new, |c| c.text()),
        old_backup: crate::backup::before()?.map_or_else(String::new, |c| c.text()),
    };
    if kit.state.len() != 32 {
        return Err(crate::fault(format!("{STATE} is damaged")));
    }
    serde_json::to_vec(&kit).map(Zeroizing::new).map_err(|e| crate::fault(e.to_string()))
}

/// The address of this machine that leads to the others. Nothing is sent: the kernel only chooses a way.
fn way_to(t: &MemberToken) -> Option<Ipv4Addr> {
    t.cores.iter().find_map(|c| {
        let s = UdpSocket::bind("0.0.0.0:0").ok()?;
        s.connect(c.address).ok()?;
        match s.local_addr().ok()?.ip() {
            IpAddr::V4(a) if !a.is_loopback() && !a.is_unspecified() => Some(a),
            _ => None,
        }
    })
}

impl Setup<'_> {
    pub(crate) fn same_address(&self) -> Done {
        let old = Here::read()?;
        if let (Some(h), Some(a)) = (&old, self.o.address)
            && h.address != a
        {
            return Err(crate::fault(format!("this machine is known to the others under {}", h.address))
                .fix("retire it, and let it join again as a new one"));
        }
        Ok(())
    }
    /// A member that was retired, for example because the disk of its store died, and has a new token now. What is
    /// left of the old one is moved away, and it begins anew. The machine stays the same node.
    async fn again(&mut self, old: &Here, t: &MemberToken) -> Result<bool, Fault> {
        let token = read_if_there(&Path::new(ETC).join("join"))?.unwrap_or_default();
        let token = String::from_utf8_lossy(&token).into_owned();
        if old.name != t.name || MemberToken::read(&token).as_ref() == Some(t) {
            return Ok(false);
        }
        let key = Path::new(crate::handing::MEMBER_KEY);
        let store = crate::has_store(Path::new(crate::DATA));
        match key.is_file() {
            true if crate::handing::still_member(key, &t.cores).await? => return Ok(false),
            true => {}
            // The members gave a new token for this name, so none of them has it, and here is nothing of a store.
            false if !store => {}
            false => {
                return Err(crate::fault(format!(
                    "{} is missing, and there is a store beside it",
                    key.display()
                ))
                .fix("if another member says that this machine is retired, move /var/lib/kermanich away"));
            }
        }
        (self.say)("The others have retired this member. It begins anew, and its programs run on".into());
        let off = ["kermanich-ui", "kermanich-core", "kermanich-courier", "openbao"];
        let _ = Command::new("systemctl").arg("stop").args(off).status();
        if let Some(u) = off.iter().find(|u| crate::is_active(u)) {
            return Err(crate::fault(format!("{u} does not stop")).fix(format!("journalctl -u {u} -n 50")));
        }
        let id = kermanich_model::Id::fresh();
        for (folder, what) in [
            (crate::DATA, &["member", "log", "state.redb", "snapshots", "member.key"][..]),
            ("/var/lib/openbao", &["raft"]),
        ] {
            let to = Path::new(folder).join(format!("before-{id}"));
            for f in what.iter().map(|f| Path::new(folder).join(f)).filter(|f| f.exists()) {
                make_folder(&to, "root", "root", 0o700)?;
                let new = to.join(f.file_name().expect("just joined"));
                fs::rename(&f, &new).map_err(|e| crate::fault(format!("{}: {e}", f.display())))?;
                self.changed(format!("{} is now {}", f.display(), new.display()));
            }
        }
        make_folder(Path::new("/var/lib/openbao/raft"), "openbao", "openbao", 0o700)?;
        // Last: without it nothing says any more that there was a member.
        fs::remove_file(Path::new(ETC).join("member.yaml"))
            .map_err(|e| crate::fault(format!("member.yaml: {e}")))?;
        Ok(true)
    }
    pub(crate) async fn member(&mut self) -> Done {
        let mut old = Here::read()?;
        if let (Some(h), Some(t)) = (&old, self.o.member.clone())
            && self.again(h, &t).await?
        {
            old = None;
        }
        if old.is_some() {
            // An earlier run was cut off after it had written everything.
            crate::handing::forget()?;
            self.here = old;
            return Ok(());
        }
        let address = match (self.o.address, &self.o.member) {
            (Some(a), _) => a,
            (None, Some(t)) => {
                let a = way_to(t).ok_or_else(|| {
                    crate::fault("this machine has no address with which it reaches the others")
                        .fix("--address <the address of this machine>")
                })?;
                self.changed(format!(
                    "the others will reach this machine at {a} (`--address` chooses another)"
                ));
                a
            }
            (None, None) => return Ok(()),
        };
        let has_secrets = fs::read_dir("/var/lib/openbao/raft").is_ok_and(|mut d| d.next().is_some());
        let mut came = None;
        let here = match &self.o.member {
            None => {
                if !Path::new(CERTIFICATE).exists() {
                    let made = rcgen::generate_simple_self_signed(vec![CLUSTER_NAME.into()])
                        .map_err(|e| crate::fault(format!("no certificate for the members: {e}")))?;
                    let key = Zeroizing::new(made.signing_key.serialize_pem());
                    write(Path::new(KEY), key.as_bytes(), "openbao", "openbao", 0o400)?;
                    write(Path::new(CERTIFICATE), made.cert.pem().as_bytes(), "root", "openbao", 0o440)?;
                }
                let openbao = "1".to_owned();
                if has_secrets {
                    // Its only member was known under an address that nobody else can use.
                    let peers = serde_json::json!([{"id": openbao, "address": format!("{address}:8201")}]);
                    let to = Path::new("/var/lib/openbao/raft/raft/peers.json");
                    let _ = Command::new("systemctl").args(["stop", "openbao"]).status();
                    write(to, peers.to_string().as_bytes(), "openbao", "openbao", 0o600)?;
                }
                Here { name: installation()?.1, address, openbao, friends: vec![] }
            }
            Some(t) => {
                if has_secrets {
                    return Err(crate::fault("this machine has an OpenBao of its own already"));
                }
                let t = t.clone();
                let (path, kit) = match self.o.kit.clone() {
                    Some(p) => {
                        let kit = fs::read(&p).map_err(|e| crate::fault(format!("{}: {e}", p.display())))?;
                        (p.display().to_string(), Zeroizing::new(kit))
                    }
                    None => {
                        let mut asks = crate::handing::Asks::new(&t, SocketAddr::from((address, MEMBERS)))?;
                        let kit = asks.keys(self.say).await?;
                        came = Some(asks);
                        ("what the others sent".into(), kit)
                    }
                };
                let at = |e: &dyn std::fmt::Display| crate::fault(format!("{path}: {e}"));
                let kit: Kit = serde_json::from_slice(&kit).map_err(|_| at(&"this is no kit"))?;
                if kit.installation != t.installation {
                    return Err(at(&format!("it belongs to the installation `{}`", kit.installation)));
                }
                same_mode(&mode()?, &Says::of_word(&kit.mode)).map_err(|why| at(&why).fix(BEGIN_AGAIN))?;
                if kit.state.len() != 32 {
                    return Err(at(&"its key for other installations is damaged"));
                }
                write(Path::new(STATE), &kit.state, "kermanich", "kermanich", 0o600)?;
                if !kit.backup.is_empty() {
                    write(Path::new(crate::backup::CONFIG), kit.backup.as_bytes(), "root", "root", 0o600)?;
                }
                if !kit.old_backup.is_empty() {
                    write(Path::new(crate::backup::OLD), kit.old_backup.as_bytes(), "root", "root", 0o600)?;
                }
                for (p, content, user) in [
                    (SEAL, &kit.seal[..], "openbao"),
                    (KEY, kit.key.as_bytes(), "openbao"),
                    (CERTIFICATE, kit.certificate.as_bytes(), "openbao"),
                    (LOGIN, &kit.login[..], "kermanich-secrets"),
                ] {
                    write(Path::new(p), content, user, user, 0o400)?;
                }
                for (f, text) in &kit.files {
                    let secret = f.strip_prefix(AWS).and_then(|f| f.strip_prefix('/'));
                    let secret = secret.filter(|f| !f.contains('/') && !f.starts_with('.'));
                    let known = SAME.iter().find(|s| s.0 == f).map(|s| s.1);
                    let Some(group) = known.or(secret.map(|_| "kermanich-broker")) else { continue };
                    let path = Path::new(ETC).join(f);
                    if read_if_there(&path)?.is_none() {
                        write(&path, text.as_bytes(), "root", group, 0o640)?;
                    }
                }
                let token = t.write().map_err(|e| crate::fault(e.to_string()))?;
                write(&Path::new(ETC).join("join"), token.as_bytes(), "root", "kermanich", 0o640)?;
                let friends = t.cores.iter().filter_map(|c| match c.address.ip() {
                    std::net::IpAddr::V4(a) => Some(a),
                    _ => None,
                });
                let openbao = format!("{}-{}", t.name, kermanich_model::Id::fresh());
                Here { name: t.name.clone(), address, openbao, friends: friends.collect() }
            }
        };
        let own = Path::new(ETC).join("node.yaml");
        if !own.exists() {
            let text = format!("# Where other nodes reach this one.\naddress: {address}\n");
            write(&own, text.as_bytes(), "root", "root", 0o644)?;
        }
        let path = Path::new(ETC).join("member.yaml");
        self.restarts("kermanich-core")?;
        self.restarts("kermanich-node")?;
        write(&path, here.text().as_bytes(), "root", "root", 0o644)?;
        self.changed(path.display());
        self.here = Some(here);
        if let Some(asks) = came {
            asks.done().await;
            crate::handing::forget()?;
        }
        Ok(())
    }

    /// The first machine is a node by itself. Any other one has to be taken in.
    pub(crate) fn node(&mut self) -> Done {
        let Some(t) = self.o.member.as_ref().and_then(|t| t.node.clone()) else { return Ok(()) };
        if Path::new("/var/lib/kermanich-node/joined").exists() {
            return Ok(());
        }
        let text = match self.o.kit {
            Some(_) => "Joining as a node. A person has to accept it on another machine:",
            None => "Joining as a node, with the key that was part of the code",
        };
        (self.say)(text.into());
        let mut c = Command::new(Path::new(LIB).join("kermanich-node"));
        match c.args(["join", &t]).status() {
            Ok(s) if s.success() => Ok(()),
            Ok(_) => Err(crate::fault("the machine did not become a node").fix("run the same setup again")),
            Err(e) => Err(crate::fault(format!("kermanich-node: {e}"))),
        }
    }
}
/// One member that is still `local`, or a store that has not said yet who its members are.
pub(crate) fn alone_without_address(all: &[MemberView]) -> bool {
    all.is_empty() || all.len() == 1 && all[0].address.parse::<SocketAddr>().is_err()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_member_is_silent_when_nobody_listens_there() {
        let door = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = door.local_addr().unwrap().port();
        let at = |a: &str| a.parse::<IpAddr>().unwrap();
        let look = |here: Ipv4Addr| {
            without_answer([at("127.0.0.1"), at("::1")].into_iter(), here, port, Duration::from_secs(1))
        };
        let other = Ipv4Addr::new(192, 0, 2, 1);
        assert!(look(other).is_empty(), "it answers");
        drop(door);
        assert_eq!(look(other), [Ipv4Addr::LOCALHOST]);
        assert!(look(Ipv4Addr::LOCALHOST).is_empty(), "nobody asks itself");
    }

    #[test]
    fn a_first_machine_is_ready_when_it_is_a_node() {
        assert!(is_there(Some(1), true) && is_there(Some(3), false));
        assert!(!is_there(Some(0), true) && !is_there(Some(0), false));
        assert!(!is_there(None, true), "a lone core that does not answer");
        assert!(is_there(None, false), "others may be away, and this setup cannot change that");
    }
    #[test]
    fn a_member_is_placed_once_the_store_has_its_address() {
        let at = |address: &str| MemberView {
            name: "m1".into(),
            id: 1,
            address: address.into(),
            leads: true,
            votes: true,
            applied: None,
            program: None,
            secrets: None,
        };
        assert!(alone_without_address(&[]) && alone_without_address(&[at("local")]));
        assert!(!alone_without_address(&[at("192.0.2.1:14611")]));
        assert!(!alone_without_address(&[at("192.0.2.1:14611"), at("192.0.2.2:14611")]));
        let new = |applied| MemberView {
            name: "m2".into(),
            leads: false,
            votes: false,
            applied,
            ..at("192.0.2.2:14611")
        };
        assert!(heard(&[at("192.0.2.1:14611"), new(Some((0, 900)))], "m2"), "it may be far behind");
        for silent in [None, Some((7, 60_000))] {
            assert!(!heard(&[at("192.0.2.1:14611"), new(silent)], "m2"));
        }
        assert!(!heard(&[new(Some((0, 0)))], "m2"), "it knows of nobody who leads");
    }
}
