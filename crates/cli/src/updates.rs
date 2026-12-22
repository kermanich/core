//! `kermanich updates`: updates of the system, machine after machine.
use crate::{
    Out,
    cluster::cluster,
    show::{clean, table, time},
    unexpected,
};
use clap::Subcommand;
use kermanich_proto::cluster::{ClusterReply, ClusterRequest, DueView, UpdatesView};

/// What is updated and when stands in the `Upkeep` of the installation: `kermanich explain Upkeep.updates`.
#[derive(Subcommand)]
pub enum UpdatesCommand {
    /// What would be done, and what is in the way. The same as without a word. Changes nothing.
    List,
    /// Begin now, without waiting for the window, and also after a stop.
    Start,
    /// Begin with no other machine, until `start`. The one that has begun is finished.
    Stop {
        #[arg(long)]
        why: String,
    },
}

pub async fn run(what: Option<UpdatesCommand>, json: bool) -> Out {
    let q = match what {
        None | Some(UpdatesCommand::List) => ClusterRequest::Updates,
        Some(UpdatesCommand::Start) => ClusterRequest::StartUpdates,
        Some(UpdatesCommand::Stop { why }) => ClusterRequest::StopUpdates { reason: why },
    };
    let ClusterReply::Updates(u) = cluster(q).await? else { return Err(unexpected()) };
    Ok((if json { format!("{:#}\n", serde_json::json!(u)) } else { show(&u) }, 0))
}
fn show(u: &UpdatesView) -> String {
    let mut rows =
        vec![["NAME", "STATE", "SECURITY", "OTHERS", "REBOOT", "ASKED"].map(str::to_owned).to_vec()];
    for m in &u.machines {
        rows.push(vec![
            m.name.clone(),
            clean(&m.state),
            m.packages.len().to_string(),
            m.others.to_string(),
            if m.reboot.is_empty() { "no" } else { "yes" }.into(),
            if m.asked == 0 { "never".into() } else { time(m.asked) },
        ]);
    }
    let mut o = table(&rows) + "\n";
    // Machines of one kind say the same, and nobody reads it five times.
    let mut said: Vec<(String, Vec<&str>)> = vec![];
    for m in &u.machines {
        for t in one(m) {
            match said.iter_mut().find(|x| x.0 == t) {
                Some(x) => x.1.push(&m.name),
                None => said.push((t, vec![&m.name])),
            }
        }
    }
    for (t, names) in said {
        o += &format!("{}: {}\n", names.join(", "), clean(&t));
    }
    o += &match (&u.stopped, u.declared, &u.window) {
        (Some((at, why)), ..) => {
            format!("Stopped since {}: {}\nGo on with: kermanich updates start\n", time(*at), clean(why))
        }
        (_, false, _) => {
            "Nothing is installed: no `Upkeep` declares `updates`. kermanich explain Upkeep.updates\n".into()
        }
        _ if u.started => "Started by a person. It ends when nothing is due any more.\n".into(),
        (.., None) => "No window is declared, so a person starts them: kermanich updates start\n".into(),
        (.., Some(w)) if u.open => format!("The window is open: {}\n", clean(w)),
        (.., Some(w)) => format!("They begin in the window: {}\n", clean(w)),
    };
    o
}
fn one(m: &DueView) -> Vec<String> {
    let mut o = vec![];
    if !m.packages.is_empty() {
        let all: Vec<String> =
            m.packages.iter().map(|p| format!("{} {} -> {}", p.name, p.from, p.to)).collect();
        o.push(format!("installs {}", all.join(", ")));
    }
    o.extend(m.reboot.iter().map(|r| format!("starts again: {r}")));
    if !m.stops.is_empty() {
        o.push(format!("stops in place, because the disk lies there: {}", m.stops.join(", ")));
    }
    o.extend(m.why.iter().map(|w| format!("waits: {w}")));
    o.extend(m.skipped.iter().map(|(at, why)| format!("passed over at {}: {why}", time(*at))));
    if m.alone {
        o.push("may start again by itself, because unattended-upgrades is told so there".into());
    }
    o
}
