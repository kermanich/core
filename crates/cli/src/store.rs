//! `kermanich store`: the two repairs that need a person, on a store that does not run.
use crate::{Out, clean, usage};
use clap::Subcommand;
use kermanich_proto::Fault;
use kermanich_store::{OpenError, Options};
use std::{io::IsTerminal as _, os::unix::fs::MetadataExt, path::PathBuf};

#[derive(Subcommand)]
pub enum StoreCommand {
    /// Go on with this machine alone, after the majority is lost FOR GOOD. What only the others had is lost.
    Recover {
        /// Do not ask.
        #[arg(long)]
        yes: bool,
    },
    /// Every version of a secret that the store names, as JSON. For `kermanich member alone`, which asks a copy.
    #[command(hide = true)]
    Secrets,
    /// Leave out one record that stops every member. Has to be done on every member.
    Skip {
        number: u64,
        #[arg(long)]
        yes: bool,
    },
}

/// Files of another owner would stop the core at its next start.
fn folder() -> Result<PathBuf, Fault> {
    let p = std::env::var_os("KERMANICH_DATA").map_or_else(|| "/var/lib/kermanich".into(), PathBuf::from);
    let at = |e| Fault::new("NoStore", format!("{}: {e}", p.display()));
    let owner = std::fs::metadata(&p).map_err(at)?.uid();
    if owner != rustix::process::geteuid().as_raw() {
        return Err(Fault::new("WrongUser", "the files of the store belong to somebody else")
            .fix("sudo -u kermanich kermanich store …"));
    }
    Ok(p)
}
fn sure(yes: bool, what: &str) -> Result<(), Fault> {
    if yes {
        return Ok(());
    }
    if !std::io::stdin().is_terminal() {
        return Err(usage("nobody is here to confirm").fix("use a terminal, or --yes"));
    }
    eprint!("{what}\nType `yes` to go on: ");
    let mut line = String::new();
    let _ = std::io::stdin().read_line(&mut line);
    if line.trim() == "yes" { Ok(()) } else { Err(usage("nothing was done")) }
}
pub fn run(c: StoreCommand) -> Out {
    let dir = folder()?;
    let no = |e: OpenError| Fault::new("Store", e.to_string()).fix("systemctl stop kermanich-core");
    // Records that are applied now may remove audit entries.
    let audit = kermanich_control::archive::Archive::open(&dir.join("audit"), Default::default())
        .map_err(|e| Fault::new("Store", format!("{}/audit: {e}", dir.display())))?;
    let mut o = Options::default();
    o.keeper = Some(audit);
    match c {
        StoreCommand::Recover { yes } => {
            sure(
                yes,
                "This machine becomes the only member. The others must be off for good: they can never come \
                 back with their old data. Changes that only they had are lost.",
            )?;
            let r = kermanich_store::recover(&dir, &o).map_err(no)?;
            let at = jiff::Timestamp::from_millisecond(r.time as i64).unwrap_or(jiff::Timestamp::UNIX_EPOCH);
            let mut t = format!(
                "This machine goes on alone with everything up to revision {}, written at {}.\n",
                r.last,
                at.strftime("%Y-%m-%d %H:%M:%S UTC")
            );
            if r.last > r.sure {
                t += &format!(
                    "Nobody knows whether revisions {} to {} were confirmed. They are kept.\n",
                    r.sure + 1,
                    r.last
                );
            }
            for p in &r.gone {
                t += &format!("Set up again before it returns: {} ({})\n", clean(&p.name), clean(&p.address));
            }
            Ok((t + "Start it: systemctl start kermanich-core\n", 0))
        }
        StoreCommand::Secrets => {
            let all = kermanich_store::content(&dir, &o, |s| {
                kermanich_control::backup::every_secret(&kermanich_control::db::View::of(s))
            });
            let all = all.map_err(no)?;
            Ok((serde_json::to_string(&all).map_err(|e| Fault::new("Store", e.to_string()))? + "\n", 0))
        }
        StoreCommand::Skip { number, yes } => {
            sure(yes, &format!("What revision {number} writes will be missing, here and on every member."))?;
            kermanich_store::skip(&dir, &o, number).map_err(no)?;
            Ok((format!("Revision {number} will be left out. Do the same on every member.\n"), 0))
        }
    }
}
