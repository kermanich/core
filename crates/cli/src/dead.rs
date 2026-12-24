//! `kermanich node confirm-dead`: what a person should have seen before they say it.
use crate::{cluster::cluster, show::clean, usage};
use kermanich_proto::{
    Fault,
    cluster::{AboutNode, ClusterReply, ClusterRequest},
};
use std::io::{IsTerminal as _, Write as _};

/// A machine that starts again is silent for minutes. So was every one that somebody called dead too early.
const RECENT_MS: u64 = 5 * 60_000;
const MANY: usize = 10;

fn ago(ms: u64) -> String {
    match ms / 1000 {
        s @ 0..120 => format!("{s} seconds ago"),
        s @ 120..7200 => format!("{} minutes ago", s / 60),
        s @ 7200..172_800 => format!("{} hours ago", s / 3600),
        s => format!("{} days ago", s / 86_400),
    }
}
fn list(all: &[String]) -> String {
    let mut t = all.iter().take(MANY).map(|x| format!("    {}\n", clean(x))).collect::<String>();
    if all.len() > MANY {
        t += &format!("    and {} more\n", all.len() - MANY);
    }
    t
}
/// What a person reads, and whether something speaks against it.
fn text(a: &AboutNode) -> (String, bool) {
    let name = clean(&a.node.name);
    let since = ago(a.now.saturating_sub(a.node.since));
    let mut t = format!("{name} is {} since {since}: {}\n", clean(&a.node.state), clean(&a.node.why));
    t += &match a.heard {
        Some(at) => format!("  last sign:  {}\n", ago(a.now.saturating_sub(at))),
        None => "  last sign:  before the member that leads now took over\n".into(),
    };
    t += &format!("  last boot:  {}\n", if a.node.boot.is_empty() { "unknown" } else { &a.node.boot });
    t += match a.seen {
        Some(true) => "  neighbours: one of them reaches it now\n",
        Some(false) => "  neighbours: none of those asked reaches it\n",
        None => "  neighbours: none could be asked\n",
    };
    t += "\nIf you say that it is off:\n";
    if a.copies.is_empty() && a.disks.is_empty() {
        t += "  nothing is left on it that could start elsewhere\n";
    }
    if !a.copies.is_empty() {
        t += &format!("  these may start on other machines:\n{}", list(&a.copies));
    }
    if !a.disks.is_empty() {
        t += &format!(
            "  these disks are on it. Local ones count as lost, others may be used elsewhere:\n{}",
            list(&a.disks)
        );
    }
    t += "  If it still runs, two programs may write the same data, and the data is damaged.\n";
    let mut wrong = vec![];
    // Without a sign to go by, the change of its state is the best that is known.
    let last = a.heard.unwrap_or(a.node.since);
    if a.now.saturating_sub(last) < RECENT_MS {
        wrong.push(format!(
            "it was heard {}. A machine that starts again is silent for minutes as well",
            ago(a.now.saturating_sub(last))
        ));
    }
    if a.seen == Some(true) {
        wrong.push("another machine reaches it at this moment, so it is NOT off".into());
    }
    for w in &wrong {
        t += &format!("\nWARNING: {w}.\n");
    }
    (t, !wrong.is_empty())
}
pub fn line(question: &str) -> Result<String, Fault> {
    eprint!("{question}");
    let _ = std::io::stderr().flush();
    let mut l = String::new();
    std::io::stdin().read_line(&mut l).map_err(|e| usage(e.to_string()))?;
    Ok(l.trim().to_owned())
}

/// Shows the machine and lets a person type its name. Gives the boot that they have seen, and their reason.
pub async fn ask(name: &str, why: Option<String>) -> Result<(String, String), Fault> {
    if !std::io::stdin().is_terminal() {
        return Err(usage("nobody is here to confirm it")
            .fix("use a terminal. In a script: --boot <ID of its last boot> --why <reason>"));
    }
    let q = ClusterRequest::AboutNode { name: name.into() };
    let ClusterReply::About(a) = cluster(q).await? else { return Err(crate::unexpected()) };
    if !["silent", "lost", "off"].contains(&a.node.state.as_str()) {
        let text = format!("{name} is {}, so something still hears it", clean(&a.node.state));
        return Err(Fault::new("NotLost", text).fix("switch the machine off first"));
    }
    eprintln!("{}", text(&a).0);
    let typed = line(&format!("Is the power of {name} off for sure? Type its name to say so: "))?;
    if typed != name {
        return Err(usage("this is not its name, so nothing was done"));
    }
    let why = match why {
        Some(w) => w,
        None => line("How do you know? This is written down: ")?,
    };
    if why.trim().is_empty() {
        return Err(usage("a reason is needed, so nothing was done"));
    }
    Ok((a.node.boot, why))
}
/// For scripts: both or none.
pub async fn confirm(
    name: String,
    boot: Option<String>,
    why: Option<String>,
) -> Result<ClusterRequest, Fault> {
    let (boot, reason) = match (boot, why) {
        (Some(b), Some(w)) => (b, w),
        (Some(_), None) => return Err(usage("--boot needs --why")),
        (None, why) => ask(&name, why).await?,
    };
    Ok(ClusterRequest::ConfirmDead { name, boot, reason })
}

#[cfg(test)]
mod tests {
    use super::*;
    use kermanich_proto::cluster::NodeView;

    fn about() -> AboutNode {
        AboutNode {
            node: NodeView {
                name: "m2".into(),
                id: "x".into(),
                state: "lost".into(),
                why: "it has not been heard for 30 s, and no neighbour sees it".into(),
                since: 1_000_000,
                labels: Default::default(),
                copies: 1,
                cpu_milli: (0, 0),
                memory_bytes: (0, 0),
                address: "100.64.2.1".into(),
                boot: "b-17".into(),
                fingerprint: String::new(),
                left: vec![],
                program: Default::default(),
                processor: "amd64".into(),
            },
            heard: Some(970_000),
            now: 970_000 + 3 * 3_600_000,
            seen: Some(false),
            copies: vec!["StatefulService/db in /shop".into()],
            disks: vec!["Volume/db-data-1 in /shop".into()],
        }
    }
    #[test]
    fn a_person_sees_what_follows_and_what_speaks_against_it() {
        let (t, doubt) = text(&about());
        assert!(!doubt && !t.contains("WARNING"), "{t}");
        for w in ["m2 is lost", "last sign:  3 hours ago", "b-17", "StatefulService/db", "Volume/db-data-1"] {
            assert!(t.contains(w), "{w}: {t}");
        }
        let (t, doubt) = text(&AboutNode { now: 970_000 + 40_000, ..about() });
        assert!(doubt && t.contains("WARNING: it was heard 40 seconds ago"), "{t}");
        let (t, doubt) = text(&AboutNode { seen: Some(true), ..about() });
        assert!(doubt && t.contains("NOT off"), "{t}");
        // A new leader has not heard it. Then the time since it is lost counts.
        let (t, doubt) = text(&AboutNode { heard: None, now: 1_060_000, ..about() });
        assert!(doubt && t.contains("took over"), "{t}");
        // What a machine wrote does not move the cursor.
        let mut a = about();
        a.copies = (0..30).map(|i| format!("Job/{i}\u{1b}[2J")).collect();
        let (t, _) = text(&a);
        assert!(!t.contains('\u{1b}') && t.contains("and 20 more"), "{t}");
    }
}
