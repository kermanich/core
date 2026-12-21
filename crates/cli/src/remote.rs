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
};
use tokio::net::UnixListener;

/// Folder of the socket that leads to another machine.
pub static SOCKETS: OnceLock<PathBuf> = OnceLock::new();

#[derive(Subcommand)]
pub enum KeyCommand {
    /// On the other machine: make a key there and print its public half.
    New,
    /// On the core: whoever has this key is this person. Prints what that person needs.
    Add {
        person: String,
        key: String,
    },
    /// On the other machine: use what `add` has printed.
    Use {
        token: String,
    },
    /// As root on a member: make a key that may do everything, for emergencies, in a new folder. Keep it
    /// with the recovery kit, not on a machine. Everybody sees when it is used.
    Administrator {
        folder: PathBuf,
    },
    List,
    /// The key with this fingerprint opens nothing any more.
    Remove {
        fingerprint: String,
    },
}
fn folder() -> Result<PathBuf, Fault> {
    if let Some(f) = std::env::var_os("KERMANICH_REMOTE") {
        return Ok(f.into());
    }
    let home = std::env::var_os("HOME").ok_or_else(|| usage("HOME is not set"))?;
    Ok(Path::new(&home).join(".config/kermanich"))
}
fn io(what: &Path) -> impl Fn(std::io::Error) -> Fault {
    let name = what.display().to_string();
    move |e| Fault::new("File", format!("{name}: {e}"))
}
pub async fn keys(c: KeyCommand, json: bool) -> Out {
    let q = match c {
        KeyCommand::New => {
            let (dir, mut b) = (folder()?, fs::DirBuilder::new());
            b.recursive(true).mode(0o700).create(&dir).map_err(io(&dir))?;
            let file = dir.join("key");
            let key = SecretKey::load_or_create(&file).map_err(io(&file))?.public().hex();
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
            let t = JoinToken::read(&token).ok_or_else(|| usage("this is not what `key add` printed"))?;
            if !t.secret.is_empty() || t.cores.is_empty() {
                return Err(usage("this token is for a node"));
            }
            let file = folder()?.join("cores");
            let mut o = fs::OpenOptions::new();
            let mut f =
                o.write(true).create(true).truncate(true).mode(0o600).open(&file).map_err(io(&file))?;
            std::io::Write::write_all(&mut f, token.trim().as_bytes()).map_err(io(&file))?;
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
        let used = if k.used == 0 { "never".into() } else { crate::show::time(k.used) };
        vec![k.person.clone(), k.fingerprint.clone(), k.by.clone(), used]
    }));
    Ok((table(&rows), 0))
}

/// Only where there is no core, and only if somebody has set it up.
pub async fn connect(what: &What) -> Result<(), Fault> {
    let here = !matches!(
        what,
        What::Setup { .. }
            | What::Machine(_)
            | What::Store(_)
            | What::Key(KeyCommand::New | KeyCommand::Use { .. })
    );
    if !here || std::env::var_os("KERMANICH_RUN").is_some() || Path::new("/run/kermanich").exists() {
        return Ok(());
    }
    let (dir, list) = (folder()?, folder()?.join("cores"));
    let text = match fs::read_to_string(&list) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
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
    tokio::spawn(async move {
        while let Ok((mut near, _)) = l.accept().await {
            let (dial, cores) = (dial.clone(), cores.clone());
            tokio::spawn(async move {
                for c in &cores {
                    match dial.dial(&c.address.to_string(), &[c.key], Purpose::Person).await {
                        Ok(mut far) => {
                            let _ = tokio::io::copy_bidirectional(&mut near, &mut far).await;
                            return;
                        }
                        Err(e) => eprintln!("kermanich: {} does not answer: {e}", c.address),
                    }
                }
            });
        }
    });
    Ok(())
}
pub fn clean_up() {
    if let Some(p) = SOCKETS.get() {
        let _ = fs::remove_dir_all(p);
    }
}
