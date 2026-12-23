//! This machine as a member of the store: its key, its address, and how it becomes a member.
use kermanich_proto::{
    client::{Reply, Request},
    cluster::{ClusterReply, ClusterRequest, JoinMember, MemberToken},
    node::CoreAt,
    tls::{Dialer, PublicKey, Purpose, SecretKey},
    version::Program,
    wire,
};
use kermanich_store::{DiskStore, MemberState, Options, Place, Start, net::Tls};
use std::{fs, io, net::SocketAddr, path::Path, sync::Arc, time::Duration};

/// What this machine knows about itself.
#[derive(Clone)]
pub struct Here {
    pub key: SecretKey,
    /// Where others reach it, for members. The door for nodes and people is one port below.
    /// `None`: nobody can, and the installation has one machine.
    pub address: Option<SocketAddr>,
    pub name: String,
    token: Option<MemberToken>,
    /// The key of the installation, which came with the token. Shows that this machine has what a member needs.
    shows: Option<SecretKey>,
}
/// Nodes and people use the port before the one of the members.
pub fn core_at(p: &Place) -> Option<CoreAt> {
    let mut address: SocketAddr = p.address.parse().ok()?;
    address.set_port(address.port().checked_sub(1)?);
    Some(CoreAt { address, key: p.key })
}
pub fn cores(all: &[MemberState]) -> Vec<CoreAt> {
    all.iter().filter_map(|m| core_at(&m.place)).collect()
}

impl Here {
    /// `member.yaml` has `name` and `address`. Without the file the machine stays alone. `join` has the
    /// token from `kermanich member add`, and counts only as long as there is no data.
    pub fn read(etc: &Path, data: &Path) -> Result<Here, String> {
        expected(etc, data)?;
        fs::create_dir_all(data).map_err(|e| format!("cannot use {}: {e}", data.display()))?;
        let key = data.join("member.key");
        let key =
            SecretKey::load_or_create(&key).map_err(|e| format!("cannot use {}: {e}", key.display()))?;
        let mut here = Here { key, address: None, name: "local".into(), token: None, shows: None };
        let p = etc.join("member.yaml");
        let text = match fs::read(&p) {
            Ok(t) => t,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(here),
            Err(e) => return Err(format!("cannot read {}: {e}", p.display())),
        };
        let docs = kermanich_file::parse(&p.display().to_string(), &text).map_err(|e| e.to_string())?;
        let get = |k: &str| {
            let found = docs.first().and_then(|d| d.value.get(k)?.as_text().map(str::to_owned));
            found.filter(|s| !s.is_empty()).ok_or(format!("{} has no `{k}`", p.display()))
        };
        here.name = get("name")?;
        let address = get("address")?;
        here.address =
            Some(address.parse().map_err(|_| format!("`{address}` is not an address with a port"))?);
        let p = etc.join("join");
        match fs::read_to_string(&p) {
            Ok(t) => {
                here.token = Some(MemberToken::read(&t).ok_or(format!("{} holds no token", p.display()))?);
                let p = data.join("state.key");
                if p.try_exists().map_err(|e| format!("cannot look at {}: {e}", p.display()))? {
                    let k = SecretKey::load_or_create(&p);
                    here.shows = Some(k.map_err(|e| format!("cannot use {}: {e}", p.display()))?);
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("cannot read {}: {e}", p.display())),
        }
        Ok(here)
    }
    pub fn options(&self) -> io::Result<Options> {
        let mut o = Options::default();
        if let Some(a) = self.address {
            o.place = Place { name: self.name.clone(), address: a.to_string(), key: self.key.public() };
            o.wires = Some(Arc::new(Tls::new(&self.key)?));
        }
        if let Some(t) = &self.token {
            o.start = Start::Join { friends: t.cores.iter().map(|c| c.key).collect() };
        }
        Ok(o)
    }
    /// Asks the others to take this machine in, until they have.
    pub async fn join(&self, store: &DiskStore) -> String {
        let (Some(t), Some(address)) = (&self.token, self.address) else {
            return std::future::pending().await;
        };
        let mut q = JoinMember {
            secret: t.secret.clone(),
            id: store.id(),
            name: self.name.clone(),
            address: address.to_string(),
            key: self.key.public(),
            program: Program::this(),
            proof: vec![],
        };
        if let Some(k) = &self.shows {
            q.proof = k.sign(&q.statement(&t.installation));
        }
        let mut last = String::new();
        while !store.members().iter().any(|m| m.id == store.id()) {
            for c in &t.cores {
                let why = match self
                    .ask(c, &Request::Cluster(ClusterRequest::JoinMember(Box::new(q.clone()))))
                    .await
                {
                    Ok(Reply::Cluster(ClusterReply::Joined { .. })) => {
                        eprintln!("core: {} has taken this machine in as a member", c.address);
                        break;
                    }
                    Ok(_) => "an answer that does not fit".into(),
                    Err(why) => why,
                };
                if why != last {
                    eprintln!("core: {} does not take this machine in: {why}", c.address);
                    last = why;
                }
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
        std::future::pending().await
    }
    async fn ask(&self, to: &CoreAt, q: &Request) -> Result<Reply, String> {
        let dial = Dialer::new(&self.key).map_err(|e| e.to_string())?;
        let s = dial
            .dial(&to.address.to_string(), &[to.key], Purpose::Person)
            .await
            .map_err(|e| e.to_string())?;
        let ask = wire::call_over(s, q);
        let late = || "no answer within 20 s".to_owned();
        tokio::time::timeout(Duration::from_secs(20), ask).await.map_err(|_| late())?.map_err(|f| f.text)
    }
}
/// Present while a new store may be made here. Only `kermanich setup` writes it, and only once.
pub const NEW: &str = "new-store";
/// A folder without a store would become a new store that leads, and it would build everything a second time beside
/// what runs. Far more often the disk is missing.
fn expected(etc: &Path, data: &Path) -> Result<(), String> {
    let any = ["member", "log", "state.redb", "snapshots"].iter().any(|f| data.join(f).exists());
    if any || data.join(NEW).exists() || etc.join("join").exists() {
        return Ok(());
    }
    Err(format!(
        "there is no store in {0}. Is its disk mounted? If the data is lost, restore a backup, or with other \
         members: `kermanich member retire` and `member add` there, and `kermanich setup --join` here. For a \
         new installation `kermanich setup` allows an empty folder with {0}/{NEW}. Nothing was changed",
        data.display()
    ))
}
pub fn known(store: &DiskStore, key: &PublicKey) -> bool {
    store.members().iter().any(|m| m.place.key == *key)
}
