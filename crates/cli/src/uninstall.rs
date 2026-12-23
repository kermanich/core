//! `kermanich uninstall`: asks and shows. What happens is in `kermanich_setup::uninstall`.
use crate::{Out, usage};
use base64::{Engine, prelude::BASE64_URL_SAFE_NO_PAD as BASE64};
use clap::Args;
use kermanich_proto::Fault;
use kermanich_setup::{backup, uninstall as work};
use std::{
    io::{self, IsTerminal, Read},
    path::{Path, PathBuf},
    time::SystemTime,
};

#[derive(Args)]
pub struct Uninstall {
    /// Say what would be removed and what would stay, and do nothing.
    #[arg(long)]
    plan: bool,
    /// Nobody can tell whether other machines belong to this installation, and you know that there are none.
    #[arg(long)]
    last_machine: bool,
    /// On the last machine: also the store, all secrets and their keys. Needs the signature of an approver.
    #[arg(long)]
    with_store: bool,
    /// What was signed, as `--with-store` alone has printed it. The signature comes from standard input or from
    /// `--signature`.
    #[arg(long, requires = "with_store")]
    content: Option<String>,
    /// File with the signature that `kermanich sign` has printed.
    #[arg(long, requires = "content")]
    signature: Option<PathBuf>,
    /// Do not ask before it begins.
    #[arg(long)]
    yes: bool,
}

pub async fn run(c: Uninstall, json: bool) -> Out {
    if json {
        return Err(usage("this command speaks only to people"));
    }
    if !cfg!(target_os = "linux") {
        return Err(usage("this is for servers").fix("on your own computer: sh install.sh --remove"));
    }
    if !rustix::process::geteuid().is_root() {
        return Err(usage("this needs root").fix("sudo kermanich uninstall --plan"));
    }
    let found = work::look().await?;
    let wish = work::Wish { last_machine: c.last_machine, with_store: c.with_store };
    let steps = work::judge(&found, &wish)?;
    let words = work::words(&found, &steps);
    if c.plan {
        return Ok((words, 0));
    }
    // After a cut the core is gone, and the first run has seen the signature.
    if steps.store_goes && found.begun.is_none() {
        let now = SystemTime::UNIX_EPOCH.elapsed().map_or(0, |d| d.as_millis() as u64);
        let (revision, approvers) = work::asked().await?;
        let Some(content) = &c.content else {
            let last = backup::doctor().unwrap_or_else(|f| Some(f.text)).unwrap_or_else(|| "none".into());
            let b = BASE64.encode(work::consent(&found, revision, &last, now));
            return Ok((
                format!(
                    "{words}\nNothing was done yet. Where the key of an approver is:\n\n  kermanich sign {b} > signature\n\nThen here, within an hour:\n\n  sudo kermanich uninstall --with-store --content {b} --signature signature\n"
                ),
                3,
            ));
        };
        let content =
            BASE64.decode(content.trim()).map_err(|_| usage("--content is not what was printed"))?;
        work::signed(&found, &content, &read(c.signature.as_deref())?, &approvers, now)?;
    }
    eprint!("{words}");
    if !c.yes {
        confirm(&found.machine)?;
    }
    work::run(&found, &steps, &mut |l| eprintln!("{l}")).await?;
    Ok((String::new(), 0))
}
fn read(p: Option<&Path>) -> Result<String, Fault> {
    let mut t = String::new();
    let r = match p {
        Some(p) => std::fs::File::open(p).and_then(|f| f.take(16 << 10).read_to_string(&mut t)),
        None => io::stdin().take(16 << 10).read_to_string(&mut t),
    };
    r.map(|_| t).map_err(|e| usage(format!("the signature cannot be read: {e}")))
}
fn confirm(machine: &str) -> Result<(), Fault> {
    if !io::stdin().is_terminal() {
        return Err(usage("nobody is here to confirm. Nothing was removed").fix("use a terminal, or --yes"));
    }
    eprint!("\nType the name of this machine, `{machine}`, to begin: ");
    let mut l = String::new();
    io::stdin().read_line(&mut l).map_err(|e| usage(e.to_string()))?;
    if l.trim() == machine { Ok(()) } else { Err(usage("not confirmed. Nothing was removed")) }
}
