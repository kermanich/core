//! `kermanich node` and `kermanich member`: the machines of an installation.
use crate::{
    Out, ask,
    show::{clean, table},
    unexpected, usage,
};
use clap::Subcommand;
use kermanich_model::units;
use kermanich_proto::{
    Fault,
    client::{Reply, Request},
    cluster::{ClusterReply, ClusterRequest, MemberView, NodeView, Role, Share, ShareOf},
};
use std::{collections::BTreeMap, time::Duration};

/// Machines that run copies.
#[derive(Subcommand)]
pub enum NodeCommand {
    /// All of them, with their state.
    List,
    /// Print a token for one machine. It is good once, for 15 minutes.
    Add {
        name: String,
        /// Such as zone=a. Decides where copies may go, and only people change it.
        #[arg(long = "label", value_name = "KEY=VALUE")]
        labels: Vec<String>,
        /// It shall run no programs. `kermanich node open` changes that later.
        #[arg(long)]
        no_programs: bool,
    },
    /// Give a machine no new copies from now on, also after restarts. What runs there stays. Copies whose
    /// disk lies there may start there again. For maintenance use `drain`, which ends by itself.
    Close {
        name: String,
        #[arg(long)]
        why: String,
    },
    /// End `close`.
    Open { name: String },
    /// Take in a machine that asks, after comparing its key with its screen.
    Accept { name: String, fingerprint: String },
    /// Change labels. KEY- removes one.
    Label { name: String, labels: Vec<String> },
    /// Move everything away, and give it nothing new.
    Drain {
        name: String,
        #[arg(long)]
        why: String,
        /// Ends by itself after this time.
        #[arg(long = "for", default_value = "2h")]
        time: String,
        /// Return once nothing is left on it.
        #[arg(long)]
        wait: bool,
    },
    /// End a drain. Also lets a blocked node in again.
    Undrain { name: String },
    /// State that a machine is off. Its volumes may then be used elsewhere, so a wrong word can damage data.
    ConfirmDead {
        name: String,
        /// ID of its last boot, from `kermanich node list --json`.
        #[arg(long)]
        boot: String,
        #[arg(long)]
        why: String,
    },
    /// Forget an empty node.
    Remove { name: String },
}
/// Machines that keep the store.
#[derive(Subcommand)]
pub enum MemberCommand {
    List,
    /// Print a token for one more member. Two that have caught up become voters together.
    Add {
        name: String,
        /// It only keeps the store and runs no programs.
        #[arg(long)]
        no_programs: bool,
    },
    /// Write a file with the keys that a new member needs. Whoever has it and a disk reads every secret.
    Kit {
        file: std::path::PathBuf,
    },
    /// Take a member out for good.
    Retire {
        name: String,
    },
    /// Read everything that the member on this machine has, and print its revision and one hash of it.
    Check,
    /// Let another member lead, before work on this machine.
    HandOver,
}
/// A person is a login on the machines of the core. Root may do everything.
#[derive(Subcommand)]
pub enum RoleCommand {
    List,
    /// Give a role in a namespace and everything below it. The first one ends the rule that every member
    /// of the group `kermanich` may do everything.
    Grant {
        person: String,
        /// viewer, developer (changes what runs), operator (permits, drains) or owner (roles, exec)
        role: String,
        #[arg(short, long, default_value = "/")]
        namespace: String,
    },
    Revoke {
        person: String,
        #[arg(short, long, default_value = "/")]
        namespace: String,
    },
}
pub async fn roles(c: RoleCommand, json: bool) -> Out {
    let q = match c {
        RoleCommand::List => ClusterRequest::Grants,
        RoleCommand::Grant { person, role, namespace } => {
            let role = Role::ALL.iter().find(|r| r.0 == role).map(|r| r.1);
            let role = role.ok_or_else(|| usage("a role is viewer, developer, operator or owner"))?;
            ClusterRequest::Grant { person, namespace: crate::path(&namespace), role }
        }
        RoleCommand::Revoke { person, namespace } => {
            ClusterRequest::Ungrant { person, namespace: crate::path(&namespace) }
        }
    };
    let ClusterReply::Grants(all) = cluster(q).await? else { return Err(unexpected()) };
    if json {
        return Ok((format!("{:#}\n", serde_json::to_value(&all).map_err(|e| usage(e.to_string()))?), 0));
    }
    if all.is_empty() {
        return Ok(("No roles yet: every member of the group `kermanich` may do everything.\n".into(), 0));
    }
    let mut rows = vec![["PERSON", "ROLE", "NAMESPACE", "BY"].map(str::to_owned).to_vec()];
    rows.extend(
        all.iter().map(|g| vec![clean(&g.person), g.role.name().into(), clean(&g.namespace), clean(&g.by)]),
    );
    Ok((table(&rows), 0))
}

/// What lies outside of the namespaces, and who may use it. Until there is a role or a share, everybody may.
#[derive(Subcommand)]
pub enum ShareCommand {
    List,
    /// `Domain` objects of this namespace may have names in this zone, such as corp.example.
    Zone {
        name: String,
        namespace: String,
        #[arg(long)]
        remove: bool,
    },
    /// Targets of this namespace may use this account of a cloud.
    Account {
        id: String,
        namespace: String,
        /// Also change it, not only look.
        #[arg(long)]
        manage: bool,
        #[arg(long)]
        remove: bool,
    },
}
pub async fn shares(c: ShareCommand, json: bool) -> Out {
    let (remove, share) = match c {
        ShareCommand::List => (false, None),
        ShareCommand::Zone { name, namespace, remove } => {
            let namespace = crate::path(&namespace);
            (remove, Some(Share { of: ShareOf::Zone, name, namespace, manage: false }))
        }
        ShareCommand::Account { id, namespace, manage, remove } => {
            let namespace = crate::path(&namespace);
            (remove, Some(Share { of: ShareOf::Account, name: id, namespace, manage }))
        }
    };
    let q = match share {
        None => ClusterRequest::Shares,
        Some(s) if remove => ClusterRequest::Unshare(s),
        Some(s) => ClusterRequest::Share(s),
    };
    let ClusterReply::Shares(all) = cluster(q).await? else { return Err(unexpected()) };
    if json {
        return Ok((format!("{:#}\n", serde_json::to_value(&all).map_err(|e| usage(e.to_string()))?), 0));
    }
    let mut rows = vec![["WHAT", "NAME", "NAMESPACE", "MAY"].map(str::to_owned).to_vec()];
    rows.extend(all.iter().map(|s| {
        let may = if s.manage { "change" } else { "use" };
        vec![s.of.name().into(), clean(&s.name), clean(&s.namespace), may.into()]
    }));
    Ok((table(&rows), 0))
}

fn labels(all: &[String]) -> Result<BTreeMap<String, String>, Fault> {
    let pair = |l: &String| {
        l.split_once('=')
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .ok_or(usage(format!("`{l}`: write KEY=VALUE")))
    };
    all.iter().map(pair).collect()
}
pub async fn cluster(q: ClusterRequest) -> Result<ClusterReply, Fault> {
    let new = matches!(q, ClusterRequest::CloseNode { .. } | ClusterRequest::OpenNode { .. });
    let r = ask(Request::Cluster(q), 30.0).await;
    let r = r.map_err(|f| match f.code == "BadRequest" && new {
        true => {
            Fault::new("OldCore", "the core is older than this program and cannot close or open machines")
                .fix("upgrade all members first. A machine that was just added can get programs until then")
        }
        false => f,
    });
    match r? {
        Reply::Cluster(r) => Ok(r),
        _ => Err(unexpected()),
    }
}
/// Before anybody has seen the token, so the machine never gets a copy.
async fn without_programs(name: String) -> Result<(), Fault> {
    let reason = "added without programs".into();
    cluster(ClusterRequest::CloseNode { name, reason }).await.map(drop)
}
pub async fn nodes(c: NodeCommand, json: bool) -> Out {
    let mut wait_for = None;
    let q = match c {
        NodeCommand::List => ClusterRequest::Nodes,
        NodeCommand::Add { name, labels: l, no_programs } => {
            let ClusterReply::Token(t) =
                cluster(ClusterRequest::AddNode { name: name.clone(), labels: labels(&l)? }).await?
            else {
                return Err(unexpected());
            };
            if no_programs {
                without_programs(name).await?;
            }
            return Ok(match json {
                true => (format!("{:#}\n", serde_json::json!({"token": t})), 0),
                false => (
                    format!(
                        "Run this on the machine within 15 minutes:\n\n  kermanich-node join {t}\n\nThen compare its key and accept it: kermanich node list\n"
                    ),
                    0,
                ),
            });
        }
        NodeCommand::Accept { name, fingerprint } => ClusterRequest::AcceptNode { name, fingerprint },
        NodeCommand::Label { name, labels: l } => {
            let (remove, set): (Vec<String>, Vec<String>) =
                l.into_iter().partition(|x| x.ends_with('-') && !x.contains('='));
            let remove = remove.into_iter().map(|x| x.trim_end_matches('-').to_owned()).collect();
            ClusterRequest::Label { name, set: labels(&set)?, remove }
        }
        NodeCommand::Drain { name, why, time, wait } => {
            let for_ms =
                units::duration(&time).ok_or_else(|| usage(format!("`{time}` is no time, such as 2h")))?;
            wait_for = wait.then(|| name.clone());
            ClusterRequest::Drain { name, reason: why, for_ms }
        }
        NodeCommand::Close { name, why } => ClusterRequest::CloseNode { name, reason: why },
        NodeCommand::Open { name } => ClusterRequest::OpenNode { name },
        NodeCommand::Undrain { name } => ClusterRequest::Undrain { name },
        NodeCommand::ConfirmDead { name, boot, why } => {
            ClusterRequest::ConfirmDead { name, boot, reason: why }
        }
        NodeCommand::Remove { name } => ClusterRequest::RemoveNode { name },
    };
    let mut r = cluster(q).await?;
    let mut said = String::new();
    while let (Some(name), ClusterReply::Nodes(all)) = (&wait_for, &r) {
        let n = all.iter().find(|n| n.name == *name).ok_or_else(unexpected)?;
        if n.left.is_empty() {
            break;
        }
        let now = n.left.join(", ");
        if now != said {
            eprintln!("still there: {}", clean(&now));
            said = now;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
        // Another member may take the lead meanwhile.
        match cluster(ClusterRequest::Nodes).await {
            Ok(new) => r = new,
            Err(f) if ["Interrupted", "NotLeader", "Timeout"].contains(&f.code.as_str()) => {}
            Err(f) => return Err(f),
        }
    }
    match r {
        ClusterReply::Nodes(all) if json => Ok((format!("{:#}\n", serde_json::json!(all)), 0)),
        ClusterReply::Nodes(all) => Ok((show_nodes(&all), 0)),
        _ => Err(unexpected()),
    }
}
pub async fn members(c: MemberCommand, json: bool) -> Out {
    let q = match c {
        MemberCommand::List => ClusterRequest::Members,
        MemberCommand::Add { name, no_programs } => {
            let ClusterReply::Token(t) = cluster(ClusterRequest::AddMember { name: name.clone() }).await?
            else {
                return Err(unexpected());
            };
            if no_programs {
                without_programs(name).await?;
            }
            return Ok(match json {
                true => (format!("{:#}\n", serde_json::json!({"token": t})), 0),
                false => (
                    format!(
                        "Write the keys with `sudo kermanich member kit <file>` and carry the file over. Then run \
                         this on the machine within 15 minutes:\n\n  kermanich setup --address <its address> \
                         --kit <file> --member {t}\n"
                    ),
                    0,
                ),
            });
        }
        MemberCommand::Kit { file } => {
            kermanich_setup::member::write_kit(&file)?;
            return Ok((format!("{}: delete it once the machine has joined\n", file.display()), 0));
        }
        MemberCommand::Retire { name } => ClusterRequest::RetireMember { name },
        MemberCommand::Check => ClusterRequest::Content,
        MemberCommand::HandOver => ClusterRequest::HandOver,
    };
    match cluster(q).await? {
        ClusterReply::Content { member, revision, hash } => Ok((format!("{member} {revision} {hash}\n"), 0)),
        ClusterReply::Members(all) if json => Ok((format!("{:#}\n", serde_json::json!(all)), 0)),
        ClusterReply::Members(all) => Ok((show_members(&all), 0)),
        _ => Err(unexpected()),
    }
}

fn gib(b: u64) -> String {
    format!("{:.1}", b as f64 / f64::from(1 << 30))
}
fn show_nodes(all: &[NodeView]) -> String {
    let mut rows = vec![];
    let mut notes = String::new();
    for n in all {
        let labels: Vec<String> = n.labels.iter().map(|(k, v)| format!("{k}={v}")).collect();
        rows.push(vec![
            n.name.clone(),
            n.state.clone(),
            n.copies.to_string(),
            format!("{:.1}/{:.1}", n.cpu_milli.0 as f64 / 1000.0, n.cpu_milli.1 as f64 / 1000.0),
            format!("{}/{}", gib(n.memory_bytes.0), gib(n.memory_bytes.1)),
            n.address.clone(),
            labels.join(" "),
        ]);
        if n.state == "joining" {
            notes +=
                &format!("{}: compare, then `kermanich node accept {} {}`\n", n.name, n.name, n.fingerprint);
        } else if !n.why.is_empty() {
            notes += &format!("{}: {}\n", n.name, clean(&n.why));
        }
        if !n.left.is_empty() {
            notes += &format!("{}: still there: {}\n", n.name, clean(&n.left.join(", ")));
        }
    }
    let head = ["NAME", "STATE", "COPIES", "CPU", "GIB", "ADDRESS", "LABELS"];
    rows.insert(0, head.map(str::to_owned).to_vec());
    table(&rows) + &notes
}
fn show_members(all: &[MemberView]) -> String {
    let newest = all.iter().filter_map(|m| m.applied).map(|a| a.0).max().unwrap_or_default();
    let mut rows = vec![];
    for m in all {
        let role = match (m.leads, m.votes) {
            (true, _) => "leads",
            (_, true) => "votes",
            _ => "catches up",
        };
        let state = match m.applied {
            None => "not heard".into(),
            Some((_, ago)) if ago > 5_000 => format!("silent for {} s", ago / 1000),
            Some((at, _)) if at + 100 < newest => format!("{} records behind", newest - at),
            Some(_) => "up to date".to_owned(),
        };
        let release = m.program.as_ref().map_or("?".to_owned(), |p| clean(&p.name));
        rows.push(vec![m.name.clone(), role.into(), state, m.address.clone(), release]);
    }
    rows.insert(0, ["NAME", "ROLE", "STATE", "ADDRESS", "RELEASE"].map(str::to_owned).to_vec());
    table(&rows)
}
