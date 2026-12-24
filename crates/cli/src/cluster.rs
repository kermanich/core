//! `kermanich node` and `kermanich member`: the machines of an installation.
use crate::{
    Out, ask,
    show::{age, clean, table},
    unexpected, usage,
};
use clap::Subcommand;
use kermanich_model::units;
use kermanich_proto::{
    Fault,
    client::{Reply, Request},
    cluster::{
        AlertsView, CephCluster, CephView, ClusterReply, ClusterRequest, Counted, InUse, MemberView,
        NodeView, PowerControl, PowerView, Role, SecretsOf, Share, ShareOf,
    },
};
use std::{collections::BTreeMap, time::Duration};

/// Machines that run copies.
#[derive(Subcommand)]
pub enum NodeCommand {
    /// All of them, with their state.
    List,
    /// What the machines say about their memory, disks, heat and network ports.
    Health {
        /// Only this one, with everything that it says.
        name: Option<String>,
    },
    /// Print a token for one machine. It is good once, for 15 minutes.
    Add {
        name: String,
        /// What fails together with it: a room, a rack or a place. Copies of a `Service` go to different ones.
        #[arg(long)]
        zone: Option<String>,
        /// Such as disk=fast. Decides where copies may go, and only people change it.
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
    /// Print a token for a node that has lost its keys, such as after a new mainboard, or whose keys somebody
    /// may have. It stays the same node, with its disks and copies.
    ReplaceKey { name: String },
    /// Take in a machine that asks, after comparing its key with its screen.
    Accept {
        name: String,
        /// From the screen of the new machine. Or the whole key, `SHA256:…`.
        code: String,
    },
    /// Change labels, such as zone=a. KEY- removes one.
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
    /// Shows the machine and what follows, and asks for its name to be typed.
    ConfirmDead {
        name: String,
        /// For scripts, instead of the question: ID of its last boot, from `kermanich node list --json`.
        #[arg(long, requires = "why")]
        boot: Option<String>,
        /// How you know it.
        #[arg(long)]
        why: Option<String>,
    },
    /// Switch machines off and on through their management controllers (BMC, Redfish).
    #[command(subcommand)]
    Power(PowerCommand),
    /// Forget an empty node.
    Remove { name: String },
}
/// Storage that somebody else runs, for volumes.
#[derive(Subcommand)]
pub enum StorageCommand {
    /// Ceph clusters, for volumes with `class: ceph`.
    #[command(subcommand)]
    Ceph(CephCommand),
}
#[derive(Subcommand)]
pub enum CephCommand {
    /// Which clusters there are, how many volumes use them, and which machines can.
    List,
    /// Add a cluster, or change its monitors, user or secret.
    Set {
        /// `main` is the one that a volume uses if it names none.
        name: String,
        /// Such as 10.0.0.1,10.0.0.2,10.0.0.3
        #[arg(long, value_delimiter = ',', required = true)]
        monitors: Vec<String>,
        /// What `ceph fsid` prints.
        #[arg(long)]
        fsid: String,
        #[arg(long)]
        pool: String,
        /// A namespace in the pool, if other installations use the pool too.
        #[arg(long, default_value = "")]
        rados_namespace: String,
        /// Without `client.`
        #[arg(long, default_value = "kermanich")]
        user: String,
        /// A Secret with the key `key`, such as Secret/ceph.
        #[arg(long)]
        secret: String,
        /// Where the Secret is.
        #[arg(short, long, default_value = "/")]
        namespace: String,
    },
    /// Forget a cluster that no volume uses. Nothing in it changes.
    Forget { name: String },
}
#[derive(Subcommand)]
pub enum PowerCommand {
    /// Which machines the core can switch off, whether that would work, and what it does now.
    List,
    /// Say how a machine is switched. The controller is read at once, and nothing is switched.
    Set {
        name: String,
        /// Such as https://10.0.0.21
        #[arg(long)]
        address: String,
        /// Such as /redfish/v1/Systems/1, if the controller has several.
        #[arg(long, default_value = "")]
        system: String,
        /// A Secret with the keys `username` and `password`, such as Secret/bmc-m2.
        #[arg(long)]
        secret: String,
        /// Where the Secret is.
        #[arg(short, long, default_value = "/")]
        namespace: String,
        /// SHA-256 of the certificate of the controller, if no authority has signed it.
        #[arg(long)]
        certificate: Option<String>,
        /// With `automatic`, a lost machine is switched off without a question when a program waits for that.
        #[arg(long, default_value = "ask", value_parser = ["ask", "automatic"])]
        fence: String,
    },
    /// Read the state of a machine from its controller now.
    Check { name: String },
    /// Only people switch this machine from now on.
    Forget { name: String },
    /// Switch a machine on that is off.
    On {
        name: String,
        #[arg(long)]
        why: String,
    },
}
/// Machines that keep the store.
#[derive(Subcommand)]
pub enum MemberCommand {
    /// All of them, who leads, and how far each one is.
    List,
    /// Bring in one more member. Prints a command for the new machine, waits for it, and asks for the code that it
    /// shows. Two members that have caught up become voters together.
    Add {
        name: String,
        /// It only keeps the store and runs no programs.
        #[arg(long)]
        no_programs: bool,
    },
    /// Let a machine in that ran the command of `member add`, and give it the keys. For when nothing waits any
    /// more, and for scripts.
    Accept {
        name: String,
        /// From the screen of the new machine.
        code: String,
    },
    /// Run on a member, as root: it leaves the store, and goes on as a machine that only runs programs. The way
    /// back is `member add`.
    Leave {
        /// Do not ask.
        #[arg(long)]
        yes: bool,
    },
    /// Run on the last member, as root, after the majority is lost FOR GOOD: it goes on alone, with its secrets.
    /// What only the others had is lost. First it tries that on a copy, and stops if a secret is missing here.
    Alone {
        /// Do not ask.
        #[arg(long)]
        yes: bool,
        /// Go on although secrets are missing here, or nobody can tell. Say why: it goes into the audit log. The disks
        /// of the others may be the last ones that have them.
        #[arg(long, value_name = "REASON")]
        without_secrets: Option<String>,
    },
    /// Write the keys that a new member needs into a file, if they are not to go over the network. Whoever has it
    /// and a disk reads every secret.
    Kit { file: std::path::PathBuf },
    /// Take members out for good. Refused while another one that votes is away: bring that one back first, or name it
    /// too.
    Retire {
        /// Name of the machine. Several that are lost go in one order.
        #[arg(required = true)]
        names: Vec<String>,
    },
    /// Read everything that the member on this machine has, and print its revision and one hash of it.
    Check,
    /// Let another member lead, before work on this machine, or a certain one. For a moment nobody takes orders.
    /// Programs go on.
    HandOver {
        /// This member and no other. It needs a vote and everything that the others have. If it does not take over
        /// in time, the old one leads again.
        #[arg(long, value_name = "MEMBER")]
        to: Option<String>,
        /// Only say whether it could.
        #[arg(long, requires = "to")]
        plan: bool,
    },
}
/// For a change that would stop names or accounts in use. Without one of these, the command says which, and changes
/// nothing.
#[derive(clap::Args)]
pub struct First {
    /// If this is the first role or share: also give the shares for what is in use, so nothing stops.
    #[arg(long)]
    keep: bool,
    /// Do it although names or accounts in use stop.
    #[arg(long, conflicts_with = "keep")]
    yes: bool,
}
impl First {
    fn in_use(&self) -> Option<InUse> {
        self.keep.then_some(InUse::Share).or(self.yes.then_some(InUse::Lose))
    }
}
/// A person is a login on the machines of the core. Root may do everything.
#[derive(Subcommand)]
pub enum RoleCommand {
    /// Who has which role, and where.
    List,
    /// Give a role in a namespace and everything below it. The first one ends the rule that every member
    /// of the group `kermanich` may do everything.
    Grant {
        person: String,
        /// planner (plans files and sees nothing else, for CI), viewer, tester (takes environments, and does everything in its own), developer (changes what runs), operator (permits, drains) or owner (roles, exec)
        role: String,
        #[arg(short, long, default_value = "/")]
        namespace: String,
        #[command(flatten)]
        first: First,
    },
    /// Take the role away that somebody has in this namespace.
    Revoke {
        person: String,
        #[arg(short, long, default_value = "/")]
        namespace: String,
    },
}
/// After a grant: where it counts.
fn counts(person: &str, role: &str, namespace: &str) -> String {
    let at = match namespace {
        "/" => "in the whole installation".to_owned(),
        n => format!("in {} and everything below it", clean(n)),
    };
    format!("{} is {role} {at}.\n\n", clean(person))
}
pub async fn roles(c: RoleCommand, json: bool) -> Out {
    let mut said = String::new();
    let q = match c {
        RoleCommand::List => ClusterRequest::Grants,
        RoleCommand::Grant { person, role, namespace, first } => {
            let role = Role::ALL.iter().find(|r| r.0 == role).map(|r| r.1);
            let role =
                role.ok_or_else(|| usage("a role is planner, viewer, tester, developer, operator or owner"))?;
            let namespace = crate::path(&namespace);
            said = counts(&person, role.name(), &namespace);
            match first.in_use() {
                Some(in_use) => ClusterRequest::GrantFirst { person, namespace, role, in_use },
                None => ClusterRequest::Grant { person, namespace, role },
            }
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
    Ok((said + &table(&rows), 0))
}

/// What lies outside of the namespaces, and who may use it. Until there is a role or a share, everybody may.
#[derive(Subcommand)]
pub enum ShareCommand {
    /// What is shared, and with which namespace.
    List,
    /// `Domain` objects of this namespace may have names in this zone, such as corp.example.
    Zone {
        name: String,
        namespace: String,
        #[arg(long, conflicts_with = "keep")]
        remove: bool,
        #[command(flatten)]
        first: First,
    },
    /// Targets of this namespace may use this account of a cloud.
    Account {
        id: String,
        namespace: String,
        /// Also change it, not only look.
        #[arg(long)]
        manage: bool,
        #[arg(long, conflicts_with = "keep")]
        remove: bool,
        #[command(flatten)]
        first: First,
    },
}
pub async fn shares(c: ShareCommand, json: bool) -> Out {
    let (remove, in_use, share) = match c {
        ShareCommand::List => (false, None, None),
        ShareCommand::Zone { name, namespace, remove, first } => {
            let namespace = crate::path(&namespace);
            (remove, first.in_use(), Some(Share { of: ShareOf::Zone, name, namespace, manage: false }))
        }
        ShareCommand::Account { id, namespace, manage, remove, first } => {
            let namespace = crate::path(&namespace);
            (remove, first.in_use(), Some(Share { of: ShareOf::Account, name: id, namespace, manage }))
        }
    };
    let q = match (share, in_use) {
        (None, _) => ClusterRequest::Shares,
        (Some(s), Some(_)) if remove => ClusterRequest::UnshareInUse(s),
        (Some(s), None) if remove => ClusterRequest::Unshare(s),
        (Some(share), Some(in_use)) => ClusterRequest::ShareFirst { share, in_use },
        (Some(s), None) => ClusterRequest::Share(s),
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

/// Whoever owns the namespace above sets it. What runs already is never stopped for it.
#[derive(Subcommand)]
pub enum LimitCommand {
    /// Limits of this namespace, above it and below it, with what is taken.
    List { namespace: Option<String> },
    /// Changes only what is named. `none` lifts that part.
    Set {
        namespace: String,
        /// Reserved together, such as 8 or 1500m.
        #[arg(long)]
        cpu: Option<String>,
        /// Reserved together, such as 16Gi.
        #[arg(long)]
        memory: Option<String>,
        /// Volumes on own machines together, such as 100Gi.
        #[arg(long)]
        disk: Option<String>,
        #[arg(long)]
        copies: Option<String>,
    },
    /// Lift all limits of this namespace. Those above it stay.
    Remove { namespace: String },
}
pub async fn limits(c: LimitCommand, json: bool) -> Out {
    let q = match c {
        LimitCommand::List { namespace } => {
            ClusterRequest::Limits { namespace: crate::path(&namespace.unwrap_or_default()) }
        }
        LimitCommand::Remove { namespace } => ClusterRequest::SetLimit {
            namespace: crate::path(&namespace),
            change: Counted::ALL.into_iter().map(|k| (k, None)).collect(),
        },
        LimitCommand::Set { namespace, cpu, memory, disk, copies } => {
            type Read = fn(&str) -> Option<u64>;
            let given: [(Counted, Option<String>, Read, &str); 4] = [
                (Counted::Cpu, cpu, units::cpu, "8 or 1500m"),
                (Counted::Memory, memory, units::size, "16Gi"),
                (Counted::Disk, disk, units::size, "100Gi"),
                (Counted::Copies, copies, |s| s.parse().ok(), "50"),
            ];
            let mut change = BTreeMap::new();
            for (k, text, read, such) in given {
                let Some(text) = text else { continue };
                let n = match text.as_str() {
                    "none" => None,
                    t => Some(read(t).ok_or_else(|| usage(format!("`{t}`: write {such}, or none")))?),
                };
                change.insert(k, n);
            }
            ClusterRequest::SetLimit { namespace: crate::path(&namespace), change }
        }
    };
    let ClusterReply::Limits(all) = cluster(q).await? else { return Err(unexpected()) };
    if json {
        return Ok((format!("{:#}\n", serde_json::to_value(&all).map_err(|e| usage(e.to_string()))?), 0));
    }
    let mut rows = vec![["NAMESPACE", "MAY HAVE", "TAKEN", "BY"].map(str::to_owned).to_vec()];
    for l in &all {
        for (k, most) in &l.most {
            let taken = l.taken.get(k).copied().unwrap_or(0);
            let over = if taken > *most { " (over)" } else { "" };
            rows.push(vec![clean(&l.namespace), k.say(*most), k.say(taken) + over, clean(&l.by)]);
        }
    }
    Ok((table(&rows), 0))
}

/// Who is told stands in the `Telemetry` of the installation: `kermanich explain Telemetry.alerts`.
#[derive(Subcommand)]
pub enum AlertCommand {
    /// All of them, with those who are told. The same as without a word.
    List,
    /// Tell nobody for a time. It ends by itself.
    Quiet {
        /// As `kermanich alert` shows it. Without it: all alerts, also those that come new.
        alert: Option<String>,
        #[arg(long = "for", default_value = "2h")]
        time: String,
        #[arg(long)]
        why: String,
    },
    /// End a quiet time.
    Loud { alert: Option<String> },
    /// Send everybody a message that says it is a test, and show who got it.
    Test,
}
pub async fn alerts(c: Option<AlertCommand>, json: bool) -> Out {
    let test = matches!(c, Some(AlertCommand::Test));
    let q = match c {
        None | Some(AlertCommand::List) => ClusterRequest::Alerts,
        Some(AlertCommand::Quiet { alert, time, why }) => {
            let for_ms = units::duration(&time).filter(|t| *t > 0);
            let for_ms = for_ms.ok_or_else(|| usage(format!("`{time}` is no time, such as 2h")))?;
            ClusterRequest::QuietAlerts { alert, for_ms, reason: why }
        }
        Some(AlertCommand::Loud { alert }) => {
            ClusterRequest::QuietAlerts { alert, for_ms: 0, reason: String::new() }
        }
        Some(AlertCommand::Test) => ClusterRequest::TestAlerts,
    };
    let ClusterReply::Alerts(a) = cluster(q).await? else { return Err(unexpected()) };
    let failed = u8::from(test && a.receivers.iter().any(|r| r.wrong.is_some()));
    if json {
        return Ok((format!("{:#}\n", serde_json::to_value(&a).map_err(|e| usage(e.to_string()))?), failed));
    }
    Ok((show_alerts(&a), failed))
}
fn show_alerts(a: &AlertsView) -> String {
    let mut o = String::new();
    for x in &a.alerts {
        let word = match (x.ended > 0, x.urgent) {
            (true, _) => "over  ",
            (_, true) => "URGENT",
            _ => "alert ",
        };
        let (text, next) = (clean(&x.text), clean(&x.next));
        o += &format!(
            "{word}  {text}\n        {}, for {}\n        next: {next}\n",
            clean(&x.name),
            age(x.since)
        );
        if !x.docs.is_empty() {
            o += &format!("        docs: {}\n", clean(&x.docs));
        }
        if x.ended == 0 && x.away > 0 {
            o += &format!(
                "        not seen any more for {}. It is over when that lasts 5 minutes\n",
                age(x.away)
            );
        }
    }
    if a.alerts.is_empty() {
        o += "nothing needs a person\n";
    }
    for q in &a.quiet {
        let left = Duration::from_millis(q.until.saturating_sub(crate::cloud::now())).as_secs().div_ceil(60);
        let what = q.alert.as_ref().map_or("all alerts are".into(), |a| format!("{} is", clean(a)));
        o += &format!("{what} quiet for {left} more minutes, says {}: {}\n", clean(&q.by), clean(&q.reason));
    }
    if a.receivers.is_empty() {
        return o + "nobody is told: kermanich explain Telemetry.alerts\n";
    }
    let mut rows = vec![["TOLD", "BY", "LAST", "WORKS"].map(str::to_owned).to_vec()];
    rows.extend(a.receivers.iter().map(|r| {
        let last = if r.last == 0 { "never".into() } else { format!("{} ago", age(r.last)) };
        let works = r.wrong.as_ref().map_or("yes".into(), |w| format!("no: {}", clean(w)));
        vec![clean(&r.name), clean(&r.kind), last, works]
    }));
    o + "\n" + &table(&rows)
}

/// Tokens are for outsiders. A copy asks for one in `pod.identity.tokens`.
#[derive(Subcommand)]
pub enum IdentityCommand {
    /// Set the address that outsiders know, such as https://id.example.com. Any web host will do.
    Issuer {
        address: String,
        /// Also when copies have tokens of the address before.
        #[arg(long)]
        replace: bool,
    },
    /// Write the files that have to be readable below that address.
    Files { folder: std::path::PathBuf },
    /// Make the next key. It signs nothing yet: publish the files again, then `use-key` after two days.
    NewKey,
    /// Sign with this key. The one before stays readable until `drop-keys`.
    UseKey {
        version: u32,
        /// After a theft: at once, also when outsiders do not know the key yet.
        #[arg(long)]
        now: bool,
    },
    /// Remove the keys before the one that signs. Publish the files again afterwards.
    DropKeys {
        /// After a theft: at once, also when copies still have tokens of theirs.
        #[arg(long)]
        now: bool,
    },
}
pub async fn identity(c: Option<IdentityCommand>, json: bool) -> Out {
    let mut to = None;
    let q = match c {
        None => ClusterRequest::Issuer,
        Some(IdentityCommand::Files { folder }) => {
            to = Some(folder);
            ClusterRequest::Issuer
        }
        Some(IdentityCommand::Issuer { address, replace }) => ClusterRequest::SetIssuer { address, replace },
        Some(IdentityCommand::NewKey) => ClusterRequest::NewIssuerKey,
        Some(IdentityCommand::UseKey { version, now }) => ClusterRequest::UseIssuerKey { version, now },
        Some(IdentityCommand::DropKeys { now }) => ClusterRequest::DropIssuerKeys { now },
    };
    let ClusterReply::Issuer(i) = cluster(q).await? else { return Err(unexpected()) };
    if i.address.is_empty() {
        let f = Fault::new("NoIssuer", "nobody has said under which address tokens are signed");
        return Err(f.fix("kermanich identity issuer https://…"));
    }
    if let Some(folder) = to {
        let mut out = String::new();
        for (path, text) in &i.files {
            // The core decides what is in the files, not where they go.
            let plain = |p: &str| !p.is_empty() && p != ".." && !p.contains(['\\', ':']);
            let at = folder.join(path);
            if !path.split('/').all(plain) {
                return Err(unexpected());
            }
            let write = || {
                std::fs::create_dir_all(at.parent().unwrap_or(&folder))?;
                std::fs::write(&at, text)
            };
            write().map_err(|e| Fault::new("Unwritable", format!("{}: {e}", at.display())))?;
            out += &format!("{}  as {}/{}\n", at.display(), clean(&i.address), clean(path));
        }
        return Ok((out, 0));
    }
    if json {
        return Ok((format!("{:#}\n", serde_json::to_value(&i).map_err(|e| usage(e.to_string()))?), 0));
    }
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    let mut rows = vec![["KEY", "ID", "AGE", "STATE"].map(str::to_owned).to_vec()];
    for k in &i.keys {
        let left = k.ready.saturating_sub(now.as_millis() as u64);
        let wait = if left > 0 { format!("in {}", hours(left)) } else { "now".into() };
        let newer = i.keys.iter().any(|s| s.signs && s.version < k.version);
        let state = match (k.signs, newer) {
            (true, _) => "signs".into(),
            (_, true) => format!("new, may sign {wait}"),
            _ => format!("old, may go {wait}"),
        };
        rows.push(vec![
            k.version.to_string(),
            clean(&k.id),
            hours((now.as_millis() as u64).saturating_sub(k.made)),
            state,
        ]);
    }
    let wrong = match &i.wrong {
        None => "Outsiders find the right files there.\n".into(),
        Some(w) => format!(
            "Outsiders cannot check new tokens: {}\nfix: kermanich identity files <folder>, and put them there\n",
            clean(w)
        ),
    };
    Ok((format!("Tokens are signed as {}\n{}{wrong}", clean(&i.address), table(&rows)), 0))
}
fn hours(ms: u64) -> String {
    match ms.div_ceil(3_600_000) {
        h if h > 72 => format!("{} days", h / 24),
        h => format!("{h} h"),
    }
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
    let new = match q {
        ClusterRequest::CloseNode { .. } | ClusterRequest::OpenNode { .. } => Some("close or open machines"),
        ClusterRequest::Power
        | ClusterRequest::SetPower { .. }
        | ClusterRequest::CheckPower { .. }
        | ClusterRequest::SwitchOn { .. } => Some("switch machines"),
        ClusterRequest::Ceph | ClusterRequest::SetCeph { .. } => Some("use Ceph"),
        ClusterRequest::AboutNode { .. } => Some("tell what is known about a machine. Use --boot and --why"),
        ClusterRequest::Asking | ClusterRequest::AcceptMember { .. } => Some("give keys to a new member"),
        ClusterRequest::HandOverTo { .. } => Some("give the lead to a certain member"),
        ClusterRequest::RetireMembers { .. } => Some("take out several members in one order"),
        ClusterRequest::Alerts | ClusterRequest::QuietAlerts { .. } | ClusterRequest::TestAlerts => {
            Some("tell people of alerts")
        }
        ClusterRequest::Limits { .. } | ClusterRequest::SetLimit { .. } => Some("keep limits"),
        ClusterRequest::GrantFirst { .. }
        | ClusterRequest::ShareFirst { .. }
        | ClusterRequest::UnshareInUse(_) => Some("look at what is in use. Write neither --keep nor --yes"),
        ClusterRequest::People | ClusterRequest::SetProvider(_) | ClusterRequest::ChangePerson { .. } => {
            Some("use a sign-in provider")
        }
        ClusterRequest::Authorities
        | ClusterRequest::NewAuthority { .. }
        | ClusterRequest::UseAuthority { .. } => Some("sign certificates of pages"),
        ClusterRequest::Issuer
        | ClusterRequest::SetIssuer { .. }
        | ClusterRequest::NewIssuerKey
        | ClusterRequest::UseIssuerKey { .. }
        | ClusterRequest::DropIssuerKeys { .. } => Some("sign tokens"),
        _ => None,
    };
    let r = ask(Request::Cluster(q), 30.0).await;
    let r = r.map_err(|f| match new.filter(|_| f.code == "BadRequest") {
        Some(what) => Fault::new("OldCore", format!("the core is older than this program and cannot {what}"))
            .fix("upgrade all members first. A machine that was just added can get programs until then"),
        None => f,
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
        NodeCommand::Health { name } => return crate::health::show(name, json).await,
        NodeCommand::Add { name, zone, labels: mut l, no_programs } => {
            l.extend(zone.map(|z| format!("zone={z}")));
            let ClusterReply::Token(t) =
                cluster(ClusterRequest::AddNode { name: name.clone(), labels: labels(&l)? }).await?
            else {
                return Err(unexpected());
            };
            if no_programs {
                without_programs(name.clone()).await?;
            }
            return Ok(match json {
                true => (format!("{:#}\n", serde_json::json!({"token": t})), 0),
                false => crate::newcomer::add_node(&name, &t).await?,
            });
        }
        NodeCommand::ReplaceKey { name } => {
            let ClusterReply::Token(t) = cluster(ClusterRequest::ReplaceKey { name }).await? else {
                return Err(unexpected());
            };
            return Ok(match json {
                true => (format!("{:#}\n", serde_json::json!({"token": t})), 0),
                false => (
                    format!(
                        "Run this on that machine within 15 minutes:\n\n  kermanich-node new-keys {t}\n\nThen compare its key and accept it: kermanich node list\n\nWas the core restored from a backup while that machine ran on? Then this instead. It keeps its keys, and says how to go on:\n\n  kermanich-node new-core {t}\n"
                    ),
                    0,
                ),
            });
        }
        NodeCommand::Accept { name, code } => ClusterRequest::AcceptNode { name, fingerprint: code },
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
        NodeCommand::ConfirmDead { name, boot, why } => crate::dead::confirm(name, boot, why).await?,
        NodeCommand::Power(c) => return power(c, json).await,
        NodeCommand::Remove { name } => ClusterRequest::RemoveNode { name },
    };
    let mut r = cluster(q).await?;
    let mut said = String::new();
    while let (Some(name), ClusterReply::Nodes(all)) = (&wait_for, &r) {
        // As the core understands a name: not the dead one of two.
        let its = |n: &&NodeView| n.name == *name || n.id == *name;
        let living = all.iter().filter(its).find(|n| n.state != "dead");
        let n = living.or_else(|| all.iter().find(its)).ok_or_else(unexpected)?;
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
pub async fn storage(c: StorageCommand, json: bool) -> Out {
    let StorageCommand::Ceph(c) = c;
    let mut only = None;
    let q = match c {
        CephCommand::List => ClusterRequest::Ceph,
        CephCommand::Set { name, monitors, fsid, pool, rados_namespace, user, secret, namespace } => {
            only = Some(name.clone());
            let secret = (crate::path(&namespace), secret);
            let is = CephCluster { monitors, cluster: fsid, pool, space: rados_namespace, user, secret };
            ClusterRequest::SetCeph { name, to: Some(Box::new(is)) }
        }
        CephCommand::Forget { name } => ClusterRequest::SetCeph { name, to: None },
    };
    let ClusterReply::Ceph(mut all) = cluster(q).await? else { return Err(unexpected()) };
    all.retain(|c| only.as_ref().is_none_or(|o| c.name == *o));
    if json {
        return Ok((format!("{:#}\n", serde_json::json!(all)), 0));
    }
    // Whoever sets something wants to see at once that it does not work.
    let bad = only.is_some() && all.iter().any(|c| !c.wrong.is_empty());
    Ok((show_ceph(&all), u8::from(bad)))
}
fn show_ceph(all: &[CephView]) -> String {
    let mut rows =
        vec![["NAME", "MONITORS", "POOL", "USER", "VOLUMES", "MACHINES"].map(str::to_owned).to_vec()];
    let mut notes = String::new();
    for c in all {
        let pool = match c.is.space.is_empty() {
            true => c.is.pool.clone(),
            false => format!("{}/{}", c.is.pool, c.is.space),
        };
        rows.push(vec![
            clean(&c.name),
            clean(&c.is.monitors.join(",")),
            clean(&pool),
            clean(&c.is.user),
            c.volumes.to_string(),
            if c.machines.is_empty() { "none".into() } else { clean(&c.machines.join(",")) },
        ]);
        if !c.wrong.is_empty() {
            notes += &format!("{}: does not work: {}\n", clean(&c.name), clean(&c.wrong));
        }
    }
    table(&rows) + &notes
}
async fn power(c: PowerCommand, json: bool) -> Out {
    let (mut only, mut done) = (None, "");
    let q = match c {
        PowerCommand::List => ClusterRequest::Power,
        PowerCommand::Set { name, address, system, secret, namespace, certificate, fence } => {
            only = Some(name.clone());
            let secret = (crate::path(&namespace), secret);
            let automatic = fence == "automatic";
            let to = Some(Box::new(PowerControl { address, system, secret, certificate, automatic }));
            ClusterRequest::SetPower { name, to }
        }
        PowerCommand::Check { name } => {
            only = Some(name.clone());
            ClusterRequest::CheckPower { name }
        }
        PowerCommand::Forget { name } => ClusterRequest::SetPower { name, to: None },
        PowerCommand::On { name, why } => {
            done = "The controller took the order. The machine is there again once it says hello.\n";
            only = Some(name.clone());
            ClusterRequest::SwitchOn { name, reason: why }
        }
    };
    let ClusterReply::Power(mut all) = cluster(q).await? else { return Err(unexpected()) };
    all.retain(|p| only.as_ref().is_none_or(|o| p.name == *o));
    if json {
        return Ok((format!("{:#}\n", serde_json::json!(all)), 0));
    }
    // Whoever sets something wants to see at once that it does not work.
    let bad = only.is_some() && all.iter().any(|p| !p.wrong.is_empty());
    Ok((done.to_owned() + &show_power(&all), u8::from(bad)))
}
fn show_power(all: &[PowerView]) -> String {
    let mut rows =
        vec![["NAME", "CONTROLLER", "WHEN LOST", "BELONGS TO IT", "READ"].map(str::to_owned).to_vec()];
    let mut notes = String::new();
    for p in all {
        let name = clean(&p.name);
        let Some(is) = &p.is else {
            rows.push(vec![name, "none".into(), "a person: confirm-dead".into(), "-".into(), "-".into()]);
            continue;
        };
        let lost = match (is.automatic, p.same) {
            (true, true) => "automatic",
            (true, false) if p.checked > 0 => "asks, as nobody can compare the two",
            _ => "asks",
        };
        let same = match (p.checked, p.same) {
            (0, _) => "?",
            (_, true) => "yes",
            _ => "not known",
        };
        let read = if p.checked == 0 { "never".into() } else { format!("{} ago", age(p.checked)) };
        rows.push(vec![name.clone(), clean(&is.address), lost.into(), same.into(), read]);
        if !p.power.is_empty() {
            notes += &format!("{name}: the controller says {}\n", clean(&p.power));
        }
        if !p.wrong.is_empty() {
            notes += &format!("{name}: does not work: {}\n", clean(&p.wrong));
        }
        if !p.now.is_empty() {
            notes += &format!("{name}: {}\n", clean(&p.now));
        }
        if let Some(id) = &p.asks {
            notes += &format!("{name}: to switch it off: kermanich approve {}\n", clean(id));
        }
    }
    table(&rows) + &notes
}
pub async fn members(c: MemberCommand, json: bool) -> Out {
    let q = match c {
        MemberCommand::Retire { names } => return listed(crate::retire::retire(names).await?, json).await,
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
                false => crate::newcomer::add(&t).await?,
            });
        }
        MemberCommand::Alone { yes, without_secrets } => {
            return crate::alone::alone(yes, without_secrets).await;
        }
        MemberCommand::Leave { yes } => return crate::leave::leave(yes).await,
        MemberCommand::Accept { name, code } => return crate::newcomer::accept(&name, &code).await,
        MemberCommand::Kit { file } => {
            kermanich_setup::member::write_kit(&file)?;
            return Ok((format!("{}: delete it once the machine has joined\n", file.display()), 0));
        }
        MemberCommand::Check => ClusterRequest::Content,
        MemberCommand::HandOver { to: None, .. } => ClusterRequest::HandOver,
        MemberCommand::HandOver { to: Some(name), plan } => return hand_over(name, plan, json).await,
    };
    listed(cluster(q).await?, json).await
}
async fn listed(r: ClusterReply, json: bool) -> Out {
    match r {
        ClusterReply::Content { member, revision, hash } => Ok((format!("{member} {revision} {hash}\n"), 0)),
        ClusterReply::Members(mut all) => {
            all.sort_by(|a, b| a.name.cmp(&b.name));
            if json {
                return Ok((format!("{:#}\n", serde_json::json!(all)), 0));
            }
            // Only a hint, so a core from before is no reason to show nothing.
            let asking = match cluster(ClusterRequest::Asking).await {
                Ok(ClusterReply::Asking(l)) => l,
                _ => vec![],
            };
            Ok((show_members(&all) + &crate::newcomer::hints(&asking), 0))
        }
        _ => Err(unexpected()),
    }
}

async fn hand_over(name: String, plan: bool, json: bool) -> Out {
    let (before, now) = match cluster(ClusterRequest::HandOverTo { name: name.clone(), plan }).await {
        Ok(ClusterReply::Lead { before, now }) => (Some(before), now),
        Ok(_) => return Err(unexpected()),
        // The member that was asked ended, or lost the lead before it could answer. So look who has it.
        Err(f)
            if !plan && matches!(f.code.as_str(), "Interrupted" | "NoLeader" | "Unreachable" | "Timeout") =>
        {
            let end = tokio::time::Instant::now() + std::time::Duration::from_secs(15);
            let leads = loop {
                if let Ok(ClusterReply::Members(all)) = cluster(ClusterRequest::Members).await
                    && let Some(m) = all.into_iter().find(|m| m.leads)
                {
                    break Some(m.name);
                }
                if tokio::time::Instant::now() >= end {
                    break None;
                }
                tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            };
            match leads {
                Some(l) if l == name => (None, l),
                Some(l) => {
                    let text = format!("{name} did not take over. {} leads now", clean(&l));
                    return Err(Fault::new("Refused", text).fix("kermanich member list"));
                }
                None => return Err(f),
            }
        }
        Err(f) => return Err(f),
    };
    if json {
        let moved = before.as_ref().map(|b| *b != now);
        return Ok((
            format!(
                "{:#}\n",
                serde_json::json!({"before": before, "now": now, "moves": moved, "plan": plan})
            ),
            0,
        ));
    }
    let now = clean(&now);
    let text = match before.map(|b| clean(&b)) {
        Some(b) if b == now => format!("{now} leads already. Nothing was changed\n"),
        Some(b) if plan => format!(
            "{now} can take the lead over from {b}. For a moment nobody takes orders, and programs go on.\n\
             Nothing was changed\n"
        ),
        Some(b) => format!("{now} leads now. Before it was {b}\n"),
        None => format!("{now} leads now\n"),
    };
    Ok((text, 0))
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
            // One that only asks to join has not said it yet.
            if n.state == "joining" { "?".into() } else { clean(&n.program.name) },
            if n.processor.is_empty() { "?".into() } else { clean(&n.processor) },
            labels.join(" "),
        ]);
        if n.state == "joining" {
            notes += &format!(
                "{0}: asks to join: kermanich node accept {0} <the code that its screen shows>\n",
                n.name
            );
        } else if !n.why.is_empty() {
            notes += &format!("{}: {}\n", n.name, clean(&n.why));
        }
        if !n.left.is_empty() {
            notes += &format!("{}: still there: {}\n", n.name, clean(&n.left.join(", ")));
        }
    }
    let head = ["NAME", "STATE", "COPIES", "CPU", "GIB", "ADDRESS", "RELEASE", "PROCESSOR", "LABELS"];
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
            // The one that leads has not heard it since it leads.
            None => "silent".into(),
            Some((_, ago)) if ago > 5_000 => format!("silent for {} s", ago / 1000),
            Some((at, _)) if at + 100 < newest => format!("{} records behind", newest - at),
            // The store is only half of a member.
            Some(_) => match m.secrets {
                None | Some(SecretsOf::Whole) => "up to date".to_owned(),
                Some(s) => s.to_string(),
            },
        };
        let release = m.program.as_ref().map_or("?".to_owned(), |p| clean(&p.name));
        rows.push(vec![m.name.clone(), role.into(), state, m.address.clone(), release]);
    }
    rows.insert(0, ["NAME", "ROLE", "STATE", "ADDRESS", "RELEASE"].map(str::to_owned).to_vec());
    table(&rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn the_list_of_nodes_says_what_runs_there() {
        let one = |name: &str, state: &str, release: &str| {
            let v = serde_json::json!({"name": name, "id": "1", "state": state, "why": "", "since": 0,
                "labels": {"zone": "a"}, "copies": 2, "cpu_milli": [500, 4000], "memory_bytes": [0, 0],
                "address": "192.0.2.1", "boot": "", "fingerprint": "", "left": [],
                "processor": if state == "ready" { "arm64" } else { "" },
                "program": {"release": 2, "name": release, "format": 1}});
            serde_json::from_value::<NodeView>(v).unwrap()
        };
        let t = show_nodes(&[one("n1", "ready", "0.2.1"), one("n2", "joining", "0.1")]);
        let words = |i: usize| t.lines().nth(i).unwrap().split_whitespace().collect::<Vec<_>>();
        assert_eq!(words(0)[5..], ["ADDRESS", "RELEASE", "PROCESSOR", "LABELS"], "{t}");
        assert_eq!(words(1)[5..], ["192.0.2.1", "0.2.1", "arm64", "zone=a"], "{t}");
        assert_eq!(words(2)[5..], ["192.0.2.1", "?", "?", "zone=a"], "{t}");
    }
    #[test]
    fn a_grant_says_where_it_counts() {
        let next = crate::signin::first_role("ann");
        assert!(next.contains("  kermanich role grant ann viewer --namespace /<namespace>\n"), "{next}");
        assert!(next.contains("Without --namespace the role counts for everything"), "{next}");
        assert_eq!(counts("ann", "viewer", "/"), "ann is viewer in the whole installation.\n\n");
        let one = counts("ann\u{1b}[2J", "viewer", "/shop");
        assert!(
            one.ends_with("is viewer in /shop and everything below it.\n\n") && !one.contains('\u{1b}'),
            "{one}"
        );
    }
    #[test]
    fn what_a_person_reads_about_the_power() {
        let is = |automatic| PowerControl {
            address: "https://10.0.0.21".into(),
            system: String::new(),
            secret: ("/".into(), "Secret/bmc".into()),
            certificate: None,
            automatic,
        };
        let one = |name: &str, automatic, checked, same| PowerView {
            name: name.into(),
            is: Some(is(automatic)),
            checked,
            same,
            ..Default::default()
        };
        let t = show_power(&[
            PowerView { name: "m1".into(), ..Default::default() },
            one("m2", true, 1, true),
            PowerView { asks: Some("op-7".into()), ..one("m3", true, 1, false) },
            PowerView { wrong: "it refuses\u{1b}[2J the login".into(), ..one("m4", false, 0, false) },
        ]);
        let line = |n: &str| t.lines().find(|l| l.starts_with(n)).unwrap().to_owned();
        assert!(line("m1").contains("confirm-dead"), "{t}");
        assert!(line("m2").contains("automatic") && line("m2").contains("yes"), "{t}");
        assert!(line("m3").contains("nobody can compare"), "{t}");
        assert!(line("m4").contains("never") && !t.contains('\u{1b}'), "{t}");
        assert!(t.contains("kermanich approve op-7") && t.contains("m4: does not work: it refuses"), "{t}");
    }
}
