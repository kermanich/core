//! A machine that others reach, and one that joins them.
use crate::{Done, ETC, LIB, LOGIN, SEAL, Setup, files::*};
use kermanich_courier::bootstrap::{CLUSTER_NAME, Cluster};
use kermanich_model::Value;
use kermanich_proto::Fault;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fs, net::Ipv4Addr, path::Path, process::Command};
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
impl Here {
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
struct Kit {
    installation: String,
    seal: Zeroizing<Vec<u8>>,
    login: Zeroizing<Vec<u8>>,
    certificate: String,
    key: Zeroizing<String>,
    state: Zeroizing<Vec<u8>>,
    /// `backup.yaml`, so that backups go on when this member leads.
    #[serde(default)]
    backup: String,
    /// `sources.yaml` and `state.yaml`. The member that leads goes by its own, so all need the same.
    #[serde(default)]
    files: BTreeMap<String, String>,
}
const SAME: [&str; 2] = ["sources.yaml", "state.yaml"];
pub fn installation() -> Result<(String, String), Fault> {
    let path = format!("{ETC}/installation.yaml");
    let text = fs::read(&path).map_err(|e| crate::fault(format!("{path}: {e}")))?;
    let docs = kermanich_file::parse(&path, &text).map_err(|e| crate::fault(e.to_string()))?;
    let get = |k: &str| docs.first().and_then(|d| d.value.get(k)).and_then(Value::as_text).map(str::to_owned);
    get("installation").zip(get("node.name")).ok_or_else(|| crate::fault(format!("{path} is incomplete")))
}
/// `kermanich member kit <file>`, as root on a member.
pub fn write_kit(to: &Path) -> Done {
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
    for f in SAME {
        if let Some(b) = read_if_there(&Path::new(ETC).join(f))? {
            let text = String::from_utf8(b).map_err(|_| crate::fault(format!("{f} is no text")))?;
            files.insert(f.to_owned(), text);
        }
    }
    let kit = Kit {
        files,
        installation: installation()?.0,
        seal: Zeroizing::new(read(SEAL)?),
        login: Zeroizing::new(read(LOGIN)?),
        certificate: text(CERTIFICATE)?,
        key: Zeroizing::new(text(KEY)?),
        state: Zeroizing::new(read(STATE)?),
        backup: crate::backup::config()?.map_or_else(String::new, |c| c.text().to_string()),
    };
    if kit.state.len() != 32 {
        return Err(crate::fault(format!("{STATE} is damaged")));
    }
    let kit = Zeroizing::new(serde_json::to_vec(&kit).map_err(|e| crate::fault(e.to_string()))?);
    write(to, &kit, "root", "root", 0o600).map(|_| ())
}

impl Setup<'_> {
    pub(crate) fn member(&mut self) -> Done {
        let old = Here::read()?;
        if let (Some(h), Some(a)) = (&old, self.o.address)
            && h.address != a
        {
            return Err(crate::fault(format!("this machine is known to the others under {}", h.address))
                .fix("retire it, and let it join again as a new one"));
        }
        let Some(address) = self.o.address.filter(|_| old.is_none()) else {
            self.here = old;
            return Ok(());
        };
        let has_secrets = fs::read_dir("/var/lib/openbao/raft").is_ok_and(|mut d| d.next().is_some());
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
                let path = self.o.kit.clone().unwrap_or_default();
                let at = |e: &dyn std::fmt::Display| crate::fault(format!("{}: {e}", path.display()));
                let kit = Zeroizing::new(fs::read(&path).map_err(|e| at(&e))?);
                let kit: Kit = serde_json::from_slice(&kit).map_err(|_| at(&"this is no kit"))?;
                if kit.installation != t.installation {
                    return Err(at(&format!("it belongs to the installation `{}`", kit.installation)));
                }
                if has_secrets {
                    return Err(crate::fault("this machine has an OpenBao of its own already"));
                }
                if kit.state.len() != 32 {
                    return Err(at(&"its key for other installations is damaged"));
                }
                write(Path::new(STATE), &kit.state, "kermanich", "kermanich", 0o600)?;
                if !kit.backup.is_empty() {
                    write(Path::new(crate::backup::CONFIG), kit.backup.as_bytes(), "root", "root", 0o600)?;
                }
                for (p, content, user) in [
                    (SEAL, &kit.seal[..], "openbao"),
                    (KEY, kit.key.as_bytes(), "openbao"),
                    (CERTIFICATE, kit.certificate.as_bytes(), "openbao"),
                    (LOGIN, &kit.login[..], "kermanich-secrets"),
                ] {
                    write(Path::new(p), content, user, user, 0o400)?;
                }
                for f in SAME {
                    let path = Path::new(ETC).join(f);
                    if let (Some(text), None) = (kit.files.get(f), read_if_there(&path)?) {
                        write(&path, text.as_bytes(), "root", "kermanich", 0o640)?;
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
        Ok(())
    }

    /// The first machine is a node by itself. Any other one has to be taken in.
    pub(crate) fn node(&mut self) -> Done {
        let Some(t) = self.o.member.as_ref().and_then(|t| t.node.clone()) else { return Ok(()) };
        if Path::new("/var/lib/kermanich-node/joined").exists() {
            return Ok(());
        }
        (self.say)("Joining as a node. A person has to accept it on another machine:".into());
        let mut c = Command::new(Path::new(LIB).join("kermanich-node"));
        match c.args(["join", &t]).status() {
            Ok(s) if s.success() => Ok(()),
            Ok(_) => Err(crate::fault("the machine did not become a node").fix("run the same setup again")),
            Err(e) => Err(crate::fault(format!("kermanich-node: {e}"))),
        }
    }
}
