//! `kermanich member alone`: the others are lost for good, and this member goes on without them.
use crate::{Out, clean, cluster::cluster, dead::line, usage};
use kermanich_proto::{
    Fault,
    cluster::{ClusterReply, ClusterRequest},
    secrets::VersionRef,
};
use kermanich_setup::alone::Alone;
use std::{io::IsTerminal as _, path::Path, process::Command, time::Duration};

/// `without`: why it goes on although secrets are missing here, or nobody can tell.
pub async fn alone(yes: bool, without: Option<String>) -> Out {
    if without.as_ref().is_some_and(|w| w.trim().is_empty()) {
        return Err(usage("--without-secrets \"<reason>\": say why"));
    }
    let me = Alone::look()?;
    if !yes {
        if !std::io::stdin().is_terminal() {
            return Err(usage("nobody is here to confirm it").fix("use a terminal, or --yes"));
        }
        let others: Vec<_> = me.others.iter().map(|a| a.to_string()).collect();
        eprint!(
            "{} becomes the only member, for the store and for the secrets.\n\
             Nobody answers at: {}\n\
             They must be off for good: they can never come back with their old data.\n\
             What only they had is lost. That is usually nothing, or the last second.\n\
             First this is tried on a copy. If a secret is missing here, nothing is changed.\n\n",
            me.name,
            others.join(", ")
        );
        if line(&format!("Type {} to go on: ", me.name))? != me.name {
            return Err(usage("this is not its name, so nothing was done"));
        }
    }
    me.stop()?;
    eprintln!("Trying it on a copy");
    let missing = match (me.missing(named).await, &without) {
        (Ok(l), _) if l.is_empty() => l,
        (found, None) => {
            // Its programs run on, and so does the search for the others.
            let back = me.back();
            if let Ok(l) = &found {
                l.iter().skip(SHOWN).for_each(|m| eprintln!("missing too: {}", clean(m)));
            }
            let mut f = stops(found);
            if let Err(b) = back {
                f.text += &format!(". And the services do not start again: {}", b.text);
            }
            return Err(f);
        }
        (Ok(l), Some(_)) => {
            l.iter().for_each(|m| eprintln!("missing: {}", clean(m)));
            l
        }
        (Err(f), Some(_)) => {
            eprintln!("nobody knows which secrets are here: {}", f.text);
            vec![format!("not known: {}", f.text)]
        }
    };
    let repair = || {
        let all = store(None, &["recover", "--yes"])?;
        // Its last line says how to start the core, which happens here.
        all.lines().filter(|l| !l.starts_with("Start it:")).for_each(|l| eprintln!("{}", clean(l)));
        Ok(())
    };
    me.go(repair, &mut |l| eprintln!("{l}"))?;
    for _ in 0..90 {
        if let Ok(ClusterReply::Members(all)) = cluster(ClusterRequest::Members).await
            && all.len() == 1
            && all[0].leads
        {
            let reason = if missing.is_empty() { String::new() } else { without.unwrap_or_default() };
            let member = me.name.clone();
            if let Err(f) =
                cluster(ClusterRequest::WentAlone { member, missing: missing.clone(), reason }).await
            {
                eprintln!("the audit log does not have it: {}", f.text);
            }
            let mut t = String::from(
                "It leads alone. Next:\n  kermanich node list                 the lost machines are listed as lost\n  \
                 kermanich node confirm-dead <name>  for each, so that its work starts elsewhere\n  \
                 kermanich member add <name>         until there are three again\n",
            );
            if !missing.is_empty() {
                t += "  kermanich operations                asks about each lost secret, and says how it is set again\n\
                      KEEP THE DISKS OF THE OTHERS: secrets are missing here, and those may be the last ones that have \
                      them\n";
            }
            return Ok((t, 0));
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    Err(Fault::new("Late", "the core does not lead yet").fix("journalctl -u kermanich-core -u openbao -n 50"))
}
/// So many are named in the fault itself.
const SHOWN: usize = 10;
fn stops(found: Result<Vec<String>, Fault>) -> Fault {
    const NEXT: &str = "keep the disks of the others: one of them may have it. If another one can start, do this there. If \
                        none can: kermanich member alone --without-secrets \"<reason>\"";
    match found {
        Ok(l) => {
            let mut all: Vec<_> = l.iter().take(SHOWN).map(|m| clean(m)).collect();
            if l.len() > SHOWN {
                all.push(format!("and {} more, listed above", l.len() - SHOWN));
            }
            Fault::new(
                "SecretsMissing",
                format!(
                    "nothing was changed. The store names what the OpenBao here does not have: {}",
                    all.join("; ")
                ),
            )
            .fix(NEXT)
        }
        Err(f) => {
            let next =
                if f.fix.is_empty() { NEXT.to_owned() } else { format!("{}. Then again. Or {NEXT}", f.fix) };
            let text =
                format!("nothing was changed. Nobody can tell whether all secrets are here: {}", f.text);
            Fault::new("SecretsNotKnown", text).fix(next)
        }
    }
}
/// `kermanich store` as the user to whom its files belong. `None`: the store of this machine.
fn store(folder: Option<&Path>, what: &[&str]) -> Result<String, Fault> {
    let no = |e: std::io::Error| Fault::new("Store", e.to_string());
    let me = std::env::current_exe().map_err(no)?;
    let mut c = Command::new("runuser");
    c.args(["-u", "kermanich", "--"]).arg(me).arg("store").args(what);
    if let Some(f) = folder {
        c.env("KERMANICH_DATA", f);
    }
    let o = c.output().map_err(no)?;
    if o.status.success() {
        return Ok(String::from_utf8_lossy(&o.stdout).into_owned());
    }
    let why: Vec<_> = String::from_utf8_lossy(&o.stderr).lines().map(clean).collect();
    Err(Fault::new("Store", why.join(" ")).fix(match folder {
        Some(_) => "",
        None => "nothing is lost: the copy is beside the data. See `kermanich store --help`",
    }))
}
/// What a copy of the store names, after it was recovered as the store itself will be.
fn named(copy: &Path) -> Result<Vec<(String, VersionRef)>, Fault> {
    store(Some(copy), &["recover", "--yes"])?;
    serde_json::from_str(&store(Some(copy), &["secrets"])?)
        .map_err(|e| Fault::new("Store", format!("the list of secrets cannot be read: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn it_names_what_is_missing_and_what_to_do() {
        let f = stops(Ok(vec!["/shop Secret db version 2".into(), "/shop the key of Volume data".into()]));
        assert!(
            f.text.contains("nothing was changed")
                && f.text.ends_with("version 2; /shop the key of Volume data")
        );
        let many: Vec<_> = (0..300).map(|n| format!("/shop Secret/s{n} version 1")).collect();
        let t = stops(Ok(many)).text;
        assert!(t.contains("s9 ") && !t.contains("s10 ") && t.ends_with("and 290 more, listed above"), "{t}");
        assert!(f.fix.contains("keep the disks") && f.fix.contains("--without-secrets"), "{f:?}");
        let f = stops(Err(Fault::new("X", "no copy could be made").fix("make room")));
        assert!(f.code == "SecretsNotKnown" && f.fix.starts_with("make room. Then again."), "{f:?}");
    }
}
