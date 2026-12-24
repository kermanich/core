//! `kermanich backup-server`: on a machine that is not part of the installation.
use crate::{Out, release, usage};
use clap::{Subcommand, ValueEnum};
use kermanich_backup::versions::moment;
use kermanich_proto::{Fault, version::RELEASED};
use kermanich_setup::keeper::server::{self, Status, gib};
use std::{
    fmt::Write as _,
    io::{IsTerminal as _, Write as _},
    path::PathBuf,
};
use zeroize::Zeroizing;

#[derive(Clone, Copy, PartialEq, ValueEnum)]
pub enum Which {
    /// For the database or the installation that makes the backups.
    Write,
    /// For restores and for the check every week. It cannot change a backup.
    Read,
}
#[derive(Subcommand)]
pub enum KeeperCommand {
    /// Make this machine a place for backups. It can be repeated.
    ///
    /// Installs the Versity S3 Gateway, which speaks S3, with a certificate of its own. It keeps every version of
    /// every file, and no login can remove one.
    Setup {
        /// Folder on a local disk that is meant for backups. Without `--disk` it has to be there.
        #[arg(long, default_value = "/srv/backups")]
        at: PathBuf,
        /// An empty disk, such as /dev/sdb. It gets a file system and is mounted at the folder. One that a backup
        /// server has used before keeps everything.
        #[arg(long)]
        disk: Option<String>,
        /// How the other machines reach this one, such as backup.example.com. Can be repeated.
        #[arg(long = "name", required = true)]
        names: Vec<String>,
        /// Where it listens, with TLS.
        #[arg(long, default_value_t = 7443)]
        port: u16,
        /// Folder with a release (`kermanich release get --backup-server`), or with the archive of the S3 program.
        /// Without it that is downloaded: from our release, or by a program that you built from its makers.
        #[arg(long)]
        from: Option<PathBuf>,
        /// Get it from this address instead, as for `kermanich setup`.
        #[arg(long, value_name = "ADDRESS", env = "KERMANICH_MIRROR")]
        mirror: Option<String>,
        /// The disk with the backups is lost, and this one is empty.
        #[arg(long)]
        new_disk: bool,
    },
    /// Make a folder for one database or one installation, with two logins.
    Add {
        /// Small letters, digits and `-`.
        name: String,
        /// So many days its backups have to reach back before an old version goes.
        #[arg(long, default_value_t = 14)]
        days: u64,
        /// So much room it may take with all old versions, such as 200Gi. Above it only this login has to stop.
        #[arg(long)]
        limit: Option<String>,
    },
    /// Let a login write nothing more, for example when somebody has stolen it. Reading goes on.
    Stop {
        /// As it was given to `add`.
        name: String,
    },
    /// Let a login write again.
    Start {
        /// As it was given to `add`.
        name: String,
    },
    /// Remove a folder with all versions and both logins. It is gone after 7 days.
    ///
    /// Without `--confirm` it only tells what would go, and who wrote there in the last day. Until it is gone,
    /// `backup-server keep` takes it back.
    Remove {
        /// As it was given to `add`.
        name: String,
        /// Only what lies below this path, such as the backups of one database that is not needed any more.
        #[arg(long)]
        path: Option<String>,
        /// What the command named without this.
        #[arg(long)]
        confirm: Option<String>,
        /// Gone at once, for whoever needs the room. Nothing brings it back.
        #[arg(long)]
        now: bool,
    },
    /// Take a removal back.
    Keep {
        /// As it was given to `add`.
        name: String,
        /// As it was given to `remove`.
        #[arg(long)]
        path: Option<String>,
    },
    /// Give a login a new secret and write it into a pipe. The one before ends.
    Login {
        /// As it was given to `add`.
        name: String,
        /// Which of both logins.
        which: Which,
    },
    /// How full the disk is, and what was removed.
    Status,
    /// Look at everything now and remove versions that nobody needs. A timer does it every day.
    Clean,
    /// Keep every login within its limit. A service does it all the time.
    #[command(hide = true)]
    Watch,
}
/// Where the archive of the S3 program is. Its checksum is in this program, so each place will do.
fn archive(from: Option<PathBuf>, mirror: Option<String>) -> Result<Option<PathBuf>, Fault> {
    let Some(name) = server::needs()? else { return Ok(from) };
    let signed = from.as_ref().is_some_and(|f| f.join("release.txt").exists());
    let there = from.as_ref().is_some_and(|f| f.is_file() || f.join(&name).exists());
    // Only a release has one of its own to download.
    if !signed && (there || RELEASED.is_none()) {
        return Ok(from);
    }
    let source = release::Source { mirror, ..release::Source::default() };
    release::beside(&source, from.as_deref().filter(|_| signed), &name).map(Some)
}

pub async fn run(c: KeeperCommand, json: bool) -> Out {
    let mut say = |t: String| eprintln!("{t}");
    match c {
        KeeperCommand::Setup { at, disk, names, port, from, mirror, new_disk } => {
            let from = archive(from, mirror)?;
            let s =
                server::setup(&at, disk.as_deref(), names, port, from.as_deref(), new_disk, &mut say).await?;
            Ok((
                format!(
                    "Next: kermanich backup-server add <name> --limit <size>. It answers at {}\n",
                    s.endpoint()
                ),
                0,
            ))
        }
        KeeperCommand::Stop { name } => {
            server::stop(&name, true).await?;
            Ok((format!("{name} may write nothing more. Next: kermanich backup-server status\n"), 0))
        }
        KeeperCommand::Start { name } => {
            server::stop(&name, false).await?;
            Ok((format!("{name} may write, as long as it is within its limit\n"), 0))
        }
        KeeperCommand::Remove { name, path, confirm, now } => {
            let text = server::remove(&name, path.as_deref(), confirm.as_deref(), now).await?;
            Ok((text + "\n", 0))
        }
        KeeperCommand::Keep { name, path } => {
            server::keep(&name, path.as_deref()).await?;
            Ok((format!("{name} stays. Next: kermanich backup-server status\n"), 0))
        }
        KeeperCommand::Watch => server::watch(&mut say).await.map(|()| (String::new(), 0)),
        KeeperCommand::Add { name, days, limit } => {
            let limit = match limit {
                Some(l) => Some(
                    kermanich_model::units::size(&l)
                        .ok_or_else(|| usage(format!("`{l}` is no size")).fix("such as --limit 200Gi"))?,
                ),
                None => None,
            };
            server::add(&name, days, limit).await?;
            Ok((format!("Next: {}\nand the same with `read` for the reader\n", pipe(&name, Which::Write)), 0))
        }
        KeeperCommand::Login { name, which } => {
            let mut out = std::io::stdout();
            if out.is_terminal() {
                return Err(usage("a secret is not written into a terminal").fix(pipe(&name, which)));
            }
            let l = server::login(&name, which == Which::Read).await?;
            let text = serde_json::json!({"key": l.key, "secret": *l.secret, "ca": l.ca});
            let text = Zeroizing::new(text.to_string());
            let r = out.write_all(text.as_bytes()).and_then(|()| out.flush());
            r.map_err(|e| usage(format!("the secret could not be handed over: {e}")))?;
            Ok((String::new(), 0))
        }
        KeeperCommand::Status => {
            let (s, all) = server::status().await?;
            let looked = all.iter().filter_map(|(_, s)| s.as_ref()?.cleaned.as_ref()).map(|c| c.at).min();
            let asleep = server::asleep(looked, server::now());
            if json {
                let all: std::collections::BTreeMap<_, _> = all.into_iter().collect();
                let v =
                    serde_json::json!({"at": s.endpoint(), "folder": s.at, "buckets": all, "faults": asleep});
                return Ok((format!("{v}\n"), 0));
            }
            let faults: String = asleep.iter().map(|a| format!("ATTENTION: {a}\n")).collect();
            let code = u8::from(!asleep.is_empty());
            Ok((format!("{} in {}\n{faults}{}", s.endpoint(), s.at.display(), shown(&all)), code))
        }
        KeeperCommand::Clean => {
            server::clean(&mut say).await?;
            Ok((shown(&server::status().await?.1), 0))
        }
    }
}
fn pipe(name: &str, which: Which) -> String {
    let which = if which == Which::Read { "read" } else { "write" };
    format!(
        "ssh <this machine> sudo kermanich backup-server login {name} {which} | kermanich secret set \
         Secret/<name> --map"
    )
}
fn percent(part: u64, of: u64) -> u64 {
    (u128::from(part) * 100).checked_div(of.into()).unwrap_or(0) as u64
}
fn shown(all: &[(String, Option<Status>)]) -> String {
    let mut t = String::new();
    if let Some(s) = all.iter().filter_map(|(_, s)| s.as_ref()).max_by_key(|s| s.at) {
        let used = percent(s.size - s.free.min(s.size), s.size);
        let _ = writeln!(t, "{}: {used} % of the disk is used, {} are free", moment(s.at), gib(s.free));
    }
    for (name, s) in all {
        let Some(s) = s else {
            let _ = writeln!(t, "{name}: not counted yet");
            continue;
        };
        let part = percent(s.used, s.limit);
        let _ = writeln!(t, "{name}: {} of {}, {part} %", gib(s.used), gib(s.limit));
        match &s.closed {
            Some(why) => {
                let _ = writeln!(t, "  IT MAY WRITE NOTHING: {why}");
            }
            None if part >= 80 => {
                let _ = writeln!(
                    t,
                    "  at 100 % it may write nothing more. A higher limit: backup-server add {name} --limit …"
                );
            }
            None => {}
        }
        for l in &s.leaving {
            let _ = writeln!(t, "  ATTENTION: {l}");
        }
        let Some(c) = &s.cleaned else { continue };
        let _ = writeln!(t, "  {} old versions, {} removed on {}", c.hidden, c.removed, moment(c.at));
        if let Some(w) = &c.why {
            let _ = writeln!(t, "  they stay: {w}");
        }
        if c.changed > 0 {
            let _ = writeln!(
                t,
                "  {} files have another content than before, though nobody writes them twice. Look at them: this may \
                 be a break-in. Their old versions stay",
                c.changed
            );
        }
    }
    t
}
