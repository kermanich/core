//! The same commands from another machine. A person there proves a key to a core over TLS.
//!
//! Every command talks to a socket, so this makes one that passes everything on.
use crate::{Out, What, cluster::cluster, show::table, unexpected, usage};
use clap::Subcommand;
use kermanich_proto::{
    Fault,
    cluster::{ClusterReply, ClusterRequest},
    join::JoinToken,
    tls::{Dialer, PublicKey, Purpose, SecretKey},
};
use std::{
    fs,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::OnceLock,
    time::Duration,
};
use tokio::{net::UnixListener, task::JoinSet};

/// Between the tries of two cores.
const APART: Duration = Duration::from_millis(250);
/// Folder of the socket that leads to another machine.
pub static SOCKETS: OnceLock<PathBuf> = OnceLock::new();
/// They lead into the VM of `kermanich dev`, and belong to the process that holds it.
static IN_VM: OnceLock<()> = OnceLock::new();
pub fn use_vm(run: PathBuf) {
    let _ = (SOCKETS.set(run), IN_VM.set(()));
}
/// Folder of the sockets, if they lead into the VM.
pub fn vm() -> Option<PathBuf> {
    IN_VM.get().and_then(|()| SOCKETS.get()).cloned()
}

#[derive(Subcommand)]
pub enum KeyCommand {
    /// On the other machine: make a key there and print its public half.
    New,
    /// On the core: whoever has this key is this person. Prints what that person needs.
    Add { person: String, key: String },
    /// On the other machine: use what `add` has printed.
    Use { token: String },
    /// As root on a member: make a key that may do everything, for emergencies, in a new folder. Keep it
    /// with the recovery kit, not on a machine. Everybody sees when it is used.
    Administrator { folder: PathBuf },
    /// Keys that open this installation, whose they are, and when they were used.
    List,
    /// The key with this fingerprint opens nothing any more.
    Remove { fingerprint: String },
}
pub fn folder() -> Result<PathBuf, Fault> {
    if let Some(f) = std::env::var_os("KERMANICH_REMOTE") {
        return Ok(f.into());
    }
    let home = std::env::var_os("HOME").ok_or_else(|| usage("HOME is not set"))?;
    Ok(Path::new(&home).join(".config/kermanich"))
}
/// The key of this computer, made when there is none.
pub fn new_key() -> Result<PublicKey, Fault> {
    let (dir, mut b) = (folder()?, fs::DirBuilder::new());
    b.recursive(true).mode(0o700).create(&dir).map_err(io(&dir))?;
    let file = dir.join("key");
    Ok(SecretKey::load_or_create(&file).map_err(io(&file))?.public())
}
/// From now on every command on this machine goes to the cores of this token.
pub fn use_token(token: &str) -> Result<(), Fault> {
    let t = JoinToken::read(token).ok_or_else(|| usage("this does not say where the cores are"))?;
    if !t.secret.is_empty() || t.cores.is_empty() {
        return Err(usage("this token is for a node"));
    }
    let file = folder()?.join("cores");
    let mut o = fs::OpenOptions::new();
    let mut f = o.write(true).create(true).truncate(true).mode(0o600).open(&file).map_err(io(&file))?;
    std::io::Write::write_all(&mut f, token.trim().as_bytes()).map_err(io(&file))
}
fn io(what: &Path) -> impl Fn(std::io::Error) -> Fault {
    let name = what.display().to_string();
    move |e| Fault::new("File", format!("{name}: {e}"))
}
pub async fn keys(c: KeyCommand, json: bool) -> Out {
    let q = match c {
        KeyCommand::New => {
            let key = new_key()?.hex();
            return Ok(match json {
                true => (format!("{:#}\n", serde_json::json!({"key": key})), 0),
                false => (
                    format!(
                        "On a machine of the core, an owner runs:\n\n  kermanich key add <login> {key}\n"
                    ),
                    0,
                ),
            });
        }
        KeyCommand::Administrator { folder } => {
            fs::DirBuilder::new().mode(0o700).create(&folder).map_err(io(&folder))?;
            let made = async {
                let file = folder.join("key");
                let key = SecretKey::load_or_create(&file).map_err(io(&file))?.public();
                let q = ClusterRequest::AddKey { person: "administrator".into(), key };
                let ClusterReply::Token(t) = cluster(q).await? else { return Err(unexpected()) };
                let file = folder.join("cores");
                fs::write(&file, t).map_err(io(&file))
            };
            if let Err(f) = made.await {
                // A key that nobody knows opens nothing, and would only confuse.
                let _ = fs::remove_dir_all(&folder);
                return Err(f);
            }
            return Ok((
                format!(
                    "Move this folder away from here. On any machine that reaches a core:\n\n  KERMANICH_REMOTE={} kermanich status\n",
                    folder.display()
                ),
                0,
            ));
        }
        KeyCommand::Use { token } => {
            use_token(&token)?;
            return Ok(("Every command on this machine now goes there.\n".into(), 0));
        }
        KeyCommand::Add { person, key } => {
            let key = PublicKey::from_hex(&key).ok_or_else(|| usage("a key is 64 digits from 0 to f"))?;
            let ClusterReply::Token(t) = cluster(ClusterRequest::AddKey { person, key }).await? else {
                return Err(unexpected());
            };
            return Ok(match json {
                true => (format!("{:#}\n", serde_json::json!({"token": t})), 0),
                false => (
                    format!(
                        "On the other machine:\n\n  kermanich key use {t}\n\nIt may do what `kermanich role grant` allows.\n"
                    ),
                    0,
                ),
            });
        }
        KeyCommand::List => ClusterRequest::Keys,
        KeyCommand::Remove { fingerprint } => ClusterRequest::RemoveKey { fingerprint },
    };
    let ClusterReply::Keys(all) = cluster(q).await? else { return Err(unexpected()) };
    if json {
        return Ok((format!("{:#}\n", serde_json::to_value(&all).map_err(|e| usage(e.to_string()))?), 0));
    }
    let mut rows = vec![["PERSON", "KEY", "BY", "USED"].map(str::to_owned).to_vec()];
    rows.extend(all.iter().map(|k| {
        let used = match (k.blocked, k.used) {
            (true, _) => "blocked".into(),
            (_, 0) => "never".into(),
            (_, at) => crate::show::time(at),
        };
        vec![k.person.clone(), k.fingerprint.clone(), k.by.clone(), used]
    }));
    Ok((table(&rows), 0))
}

/// The installation that this computer talks to, if the token has said its name.
pub fn installation() -> Option<String> {
    let t = fs::read_to_string(folder().ok()?.join("cores")).ok()?;
    JoinToken::read(&t).map(|t| t.name).filter(|n| !n.is_empty())
}

/// Only where there is no core, and only if somebody has set it up.
pub async fn connect(what: &What, dev: bool) -> Result<(), Fault> {
    let here = !matches!(
        what,
        What::Setup(_)
            | What::Release(_)
            | What::Uninstall(_)
            | What::Machine(_)
            | What::Store(_)
            | What::Key(KeyCommand::New | KeyCommand::Use { .. })
            // It opens the way itself.
            | What::Signin(_)
            // Only when it does not know an answer.
            | What::Explain { .. }
            // It has its own way.
            | What::Dev(_)
            | What::Machine_ { .. }
            | What::Inside(_)
            // Files, and nothing else.
            | What::Check(_)
            | What::Init(_)
            | What::Schema(_)
            | What::Fmt { .. }
            | What::Id
            | What::Completion(_)
            | What::Man(_)
            // Later and silently, and only for a name.
            | What::Complete(_)
            | What::Ci(crate::ci::CiCommand::Login { .. })
            // Writes a file for an account in which nothing is yet.
            | What::Cloud(crate::accounts::CloudCommand::Start(_))
    );
    if !here {
        return Ok(());
    }
    if !dev {
        return open().await.map(drop);
    }
    // Never another one, also not when the VM is off.
    let run = crate::dev::running();
    use_vm(run.ok_or_else(|| {
        Fault::new("Dev", "the VM of `kermanich dev` does not run").fix("kermanich dev up")
    })?);
    Ok(())
}
/// Whether this is a machine of an installation, or somebody says so.
pub fn is_here() -> bool {
    // Whoever names a folder means it, also on a machine that has a core: a job of CI there is not that core.
    let named = std::env::var_os("KERMANICH_REMOTE").is_some();
    std::env::var_os("KERMANICH_RUN").is_some() || !named && Path::new("/run/kermanich").exists()
}
/// Somebody asks for an installation, and nothing on this computer says where one is.
pub fn nowhere() -> Fault {
    if vm().is_some() {
        return Fault::new("Unreachable", "the core in the VM does not answer").fix("kermanich dev status");
    }
    if SOCKETS.get().is_some() {
        let text = "none of the machines in your key answers";
        return Fault::new("Unreachable", text)
            .fix("check the network, or ask whoever runs the installation");
    }
    let place = folder().map_or("~/.config/kermanich".into(), |f| f.display().to_string());
    let text = format!(
        "there is no installation to ask. Looked for one on this machine (/run/kermanich) and for a key to one elsewhere ({place}/cores)"
    );
    let mut next = vec![
        "one runs elsewhere:  kermanich key new, and an owner says how to go on",
        "you have a token:    kermanich key use <token>",
        "only files to check: kermanich check <folder>, which needs none",
    ];
    if cfg!(target_os = "linux") {
        next.push("make one to try:     kermanich dev up, in a small VM on this computer");
        next.push("make one here:       kermanich setup, on an empty Debian 13 machine");
    } else {
        next.push("make one:            kermanich setup, on an empty Debian 13 machine. Not on this system");
    }
    Fault::new("Unreachable", text).fix(next.join("\n"))
}
/// `false`: there is a core here, or nobody has said where one is.
pub async fn open() -> Result<bool, Fault> {
    if is_here() {
        return Ok(false);
    }
    let (dir, list) = (folder()?, folder()?.join("cores"));
    let text = match fs::read_to_string(&list) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            // Nobody has said where one is. Then the VM is the only one that can be meant.
            crate::dev::running().into_iter().for_each(use_vm);
            return Ok(false);
        }
        r => r.map_err(io(&list))?,
    };
    let cores = JoinToken::read(&text).ok_or_else(|| usage(format!("{} is damaged", list.display())))?.cores;
    let file = dir.join("key");
    if !file.exists() {
        return Err(usage(format!("{} is missing", file.display())));
    }
    let key = SecretKey::load_or_create(&file).map_err(io(&file))?;
    let dial = Dialer::new(&key).map_err(io(&file))?;
    let own = dir.join(format!("run-{}", std::process::id()));
    fs::DirBuilder::new().mode(0o700).create(&own).map_err(io(&own))?;
    let _ = SOCKETS.set(own.clone());
    let socket = own.join("client.sock");
    let l = UnixListener::bind(&socket).map_err(io(&socket))?;
    let last = dir.join("last");
    tokio::spawn(async move {
        while let Ok((mut near, _)) = l.accept().await {
            let (dial, mut cores, last) = (dial.clone(), cores.clone(), last.clone());
            tokio::spawn(async move {
                // The one that answered last time first, and all the others a moment later. A machine
                // without power says nothing at all, and nobody should wait for that.
                let known = fs::read_to_string(&last).unwrap_or_default();
                cores.sort_by_key(|c| c.address.to_string() != known.trim());
                let mut tries = JoinSet::new();
                for (n, c) in cores.into_iter().enumerate() {
                    let dial = dial.clone();
                    tries.spawn(async move {
                        tokio::time::sleep(APART * n as u32).await;
                        let address = c.address.to_string();
                        (dial.dial(&address, &[c.key], Purpose::Person).await, address)
                    });
                }
                let mut silent = vec![];
                while let Some(r) = tries.join_next().await {
                    match r {
                        Ok((Ok(mut far), address)) => {
                            tries.abort_all();
                            if address != known.trim() {
                                let _ = fs::write(&last, address);
                            }
                            let _ = tokio::io::copy_bidirectional(&mut near, &mut far).await;
                            return;
                        }
                        Ok((Err(e), address)) => silent.push(format!("{address} does not answer: {e}")),
                        Err(_) => {}
                    }
                }
                silent.iter().for_each(|s| eprintln!("kermanich: {s}"));
            });
        }
    });
    Ok(true)
}
pub fn clean_up() {
    if let Some(p) = SOCKETS.get().filter(|_| vm().is_none()) {
        let _ = fs::remove_dir_all(p);
    }
}
