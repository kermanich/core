//! `kermanich upgrade`: one machine after the other, and only while everything else is well.
//!
//! It keeps no state of its own. Before every step it looks at all machines again and takes the next one
//! from what it sees, so it can be stopped at any moment and started again, also on another machine.
//!
//! The order is that of kubeadm: first what decides, then what carries out, so that an agent is never newer
//! than the core. It goes over SSH like k0sctl, because the first upgrade starts from programs that know
//! nothing about upgrades, and so that no program in the cluster may replace programs.
mod care;
mod order;
mod site;

pub use site::Site;

use crate::{
    Out,
    cluster::cluster,
    release::{self, Programs},
    show::clean,
    unexpected, usage,
};
use care::Care;
use clap::{Args, Subcommand};
use kermanich_model::Value;
use kermanich_proto::{
    Fault,
    client::{Reply, Request},
    cluster::{ClusterReply, ClusterRequest, NodeView},
    version::{FORMAT, Program},
};
use kermanich_release::Version;
use kermanich_setup::{
    backup::Ready,
    bundle::{MANIFEST, Manifest},
    units::LIB,
    upgrade::{Awaits, Part},
};
use order::*;
use site::TOOL;
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{IsTerminal, Write},
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

#[derive(Args)]
pub struct Upgrade {
    /// Folder with the new release, from `kermanich release get`. Without it the next release is downloaded.
    /// For programs that you built: the folder with them, once for each kind of processor.
    #[arg(long)]
    from: Vec<PathBuf>,
    #[command(flatten)]
    source: release::Source,
    /// Only say whether there is something newer, and whether this release was taken back.
    #[arg(long, conflicts_with_all = ["from", "version"])]
    check: bool,
    /// Go on without a good backup of the installation. The reason goes into the audit log.
    #[arg(long, value_name = "REASON")]
    without_backup: Option<String>,
    #[command(flatten)]
    how: How,
    #[command(subcommand)]
    what: Option<UpgradeCommand>,
}
#[derive(Args, Clone)]
pub struct How {
    /// Only show what would be done.
    #[arg(long, global = true)]
    pub plan: bool,
    /// Do not ask.
    #[arg(long, global = true)]
    pub yes: bool,
    /// Program and options that reach a machine.
    #[arg(long, global = true, default_value = "ssh")]
    ssh: String,
    /// User on the other machines: root, or one that may use `sudo` without a password.
    #[arg(long, global = true, default_value = "root")]
    user: String,
    /// Where SSH finds a machine, if not at the address that the cluster knows. Can be repeated.
    #[arg(long = "at", global = true, value_name = "NAME=HOST")]
    at: Vec<String>,
    /// Leave out a machine that is off. It has to be upgraded or removed before `finish`. Can be repeated.
    #[arg(long, global = true, value_name = "NAME")]
    without: Vec<String>,
    /// How long a machine may take to become well again.
    #[arg(long, global = true, value_name = "SECONDS", default_value_t = 300)]
    patience: u64,
}
#[derive(Subcommand)]
pub enum UpgradeCommand {
    /// Bring the programs from before the last upgrade back. Possible until `finish`.
    Back,
    /// Allow the new programs to write what those from before cannot read. This ends the way back.
    Finish,
    /// For whoever makes a release: write `manifest.json` for the programs in this folder.
    Pack { folder: PathBuf },
}
/// What the command runs on each machine.
#[derive(Subcommand)]
pub enum MachineCommand {
    Look,
    Replace {
        part: String,
        from: PathBuf,
        /// Who vouches for the programs.
        #[arg(long, default_value = "")]
        origin: String,
    },
    Back {
        part: String,
    },
    /// What this machine is to get: name and id of the bundle, and in hex why there is no backup. Without them nothing.
    Expect {
        words: Vec<String>,
    },
    HandOver,
    Raise {
        to: u32,
    },
    Tidy,
    /// Account, reader and writer, and for a certificate region and alias.
    Connect {
        words: Vec<String>,
    },
    Disconnect {
        account: String,
    },
}

pub async fn machine(c: MachineCommand) -> Out {
    let part = |p: &str| Part::parse(p).ok_or_else(|| usage(format!("there is no part `{p}`")));
    let say = &mut |l: String| eprintln!("{}", clean(&l));
    match c {
        MachineCommand::Look => {
            let machine = kermanich_setup::upgrade::look().await?;
            let core = if machine.member { Some(core().await.map_err(|f| f.text)) } else { None };
            return Ok((format!("{}\n", serde_json::json!(Seen { machine, core })), 0));
        }
        MachineCommand::Replace { part: p, from, origin } => {
            kermanich_setup::upgrade::replace(part(&p)?, &from, &origin, say).await?
        }
        MachineCommand::Back { part: p } => kermanich_setup::upgrade::back(part(&p)?, say).await?,
        MachineCommand::Expect { words } => kermanich_setup::upgrade::expect(match &words[..] {
            [] => None,
            [name, id] => Some(Awaits { name: name.clone(), id: id.clone(), without_backup: None }),
            [name, id, why] => {
                let why = care::unhex(why).ok_or_else(|| usage("a reason in hex that is not empty"))?;
                Some(Awaits { name: name.clone(), id: id.clone(), without_backup: Some(why) })
            }
            _ => return Err(usage("a name, an id and a reason, or nothing")),
        })?,
        MachineCommand::HandOver => cluster(ClusterRequest::HandOver).await.map(|_| ())?,
        MachineCommand::Raise { to } => cluster(ClusterRequest::RaiseFormat { to }).await.map(|_| ())?,
        MachineCommand::Tidy => kermanich_setup::upgrade::tidy()?,
        MachineCommand::Connect { words } => {
            kermanich_setup::accounts::connect(&kermanich_setup::accounts::Connection::from_words(&words)?)?
        }
        MachineCommand::Disconnect { account } => kermanich_setup::accounts::disconnect(&account)?,
    }
    Ok((String::new(), 0))
}
async fn core() -> Result<Core, Fault> {
    let ClusterReply::Members(members) = cluster(ClusterRequest::Members).await? else {
        return Err(unexpected());
    };
    let ClusterReply::Nodes(nodes) = cluster(ClusterRequest::Nodes).await? else { return Err(unexpected()) };
    let Reply::Status(status) = crate::ask(Request::Status, 10.0).await? else { return Err(unexpected()) };
    let (format, behind) = match cluster(ClusterRequest::Format).await {
        Ok(ClusterReply::Format { now, behind, .. }) => (now, behind),
        // The first release does not know the question.
        Err(f) if f.code == "BadRequest" => (1, vec![]),
        Err(f) => return Err(f),
        Ok(_) => return Err(unexpected()),
    };
    let settled = status.get("settled").and_then(Value::as_bool) == Some(true);
    Ok(Core { members, nodes, settled, format, behind })
}

/// How long OpenBao may take to choose who leads. It was 13 s after all machines had restarted together.
const LEADS: Duration = Duration::from_secs(60);
fn stop(why: impl Into<String>) -> Fault {
    Fault::new("Upgrade", why)
}
fn tell(since: Instant, t: impl std::fmt::Display) {
    eprintln!("{:6.1} s  {t}", since.elapsed().as_secs_f32());
}
/// Shows the plan, and goes on only when a person agrees.
pub fn agreed(plan: &str, yes: bool) -> Result<(), Fault> {
    eprintln!("{plan}");
    if yes {
        return Ok(());
    }
    eprint!("Type `yes` to begin: ");
    let _ = std::io::stderr().flush();
    let (mut l, input) = (String::new(), std::io::stdin());
    if input.is_terminal() && input.read_line(&mut l).is_ok() && l.trim() == "yes" {
        return Ok(());
    }
    Err(stop("nothing was changed").fix("answer `yes`, or use --yes"))
}

/// Reads and checks every program before anything is copied.
fn bundles(from: &[PathBuf]) -> Result<BTreeMap<String, Manifest>, Fault> {
    let mut to = BTreeMap::new();
    for f in from {
        let m =
            Manifest::read(f)?.ok_or_else(|| usage(format!("{} is missing", f.join(MANIFEST).display())))?;
        for p in [Part::Services, Part::Agent] {
            m.programs(f, &p.programs_in(&m))?;
        }
        let this = Program::this();
        if m.program != this {
            let text =
                format!("these programs have release {}, and this command has {}", m.program.name, this.name);
            return Err(usage(text).fix("use the `kermanich` of that release"));
        }
        if to.insert(m.cpu.clone(), m).is_some() {
            return Err(usage("two folders in --from are for the same processor"));
        }
    }
    if to.is_empty() {
        return Err(usage("--from <folder with the new release>"));
    }
    Ok(to)
}
fn folder_for(from: &[PathBuf], cpu: &str) -> Result<Option<PathBuf>, Fault> {
    for f in from {
        if Manifest::read(f)?.is_some_and(|m| m.cpu == cpu) {
            return Ok(Some(f.clone()));
        }
    }
    Ok(None)
}

/// The oldest version that a machine of the cluster has.
async fn installed() -> Result<Version, Fault> {
    let ClusterReply::Nodes(nodes) = cluster(ClusterRequest::Nodes).await? else { return Err(unexpected()) };
    let all = nodes.iter().filter(|n| n.state != "joining");
    let v = |n: &NodeView| Version { release: n.program.release, repair: n.program.repair() };
    all.map(v).min().ok_or_else(|| stop("nobody says which release is installed").fix("--version <version>"))
}

pub async fn run(u: Upgrade) -> Out {
    if u.check {
        return Ok((release::news(&u.source, installed().await?)?, 0));
    }
    let since = Instant::now();
    let mut site = None;
    let mut programs = Programs::none();
    let (goal, how, finish) = match u.what {
        Some(UpgradeCommand::Pack { folder }) => {
            let m = Manifest::pack(&folder)?;
            let at = folder.join(MANIFEST);
            return Ok((format!("{}: release {} for {}\n", at.display(), m.program.name, m.cpu), 0));
        }
        Some(_) if !u.from.is_empty() => return Err(usage("--from is for the way forward only")),
        Some(_) if u.without_backup.is_some() => {
            return Err(usage("--without-backup is for the way forward only"));
        }
        Some(UpgradeCommand::Back) => (Goal::Back, u.how, false),
        Some(UpgradeCommand::Finish) => (Goal::Back, u.how, true),
        None => {
            // Everything of a folder is checked before anybody is asked. What to download depends on the machines.
            let mut cpus = vec![];
            let mut now = Version { release: 0, repair: 0 };
            if u.from.is_empty() {
                let s = Site::find(u.how.clone()).await?;
                for n in s.hosts.keys() {
                    let cpu = s.run(n, "uname -m", 20).await.map_err(|e| unreached(&s, n, &e))?;
                    cpus.push(cpu.trim().to_owned());
                }
                now = installed().await?;
                site = Some(s);
            }
            match release::for_upgrade(&u.source, &u.from, now, &cpus)? {
                Some(p) => programs = p,
                None => return Ok((format!("{now} is installed, and there is nothing newer.\n"), 0)),
            }
            (Goal::Forward(bundles(&programs.folders)?), u.how, false)
        }
    };
    let site = match site {
        Some(s) => s,
        None => Site::find(how.clone()).await?,
    };
    let site = Arc::new(site);
    for n in site.hosts.keys() {
        tool_there(&site, n, &goal, &programs.folders).await?;
    }
    let mut all = look_first(&site, &goal, since).await;
    if finish {
        return finishes(&site, &all, since).await;
    }
    let no = reasons(&goal, &all, &how.without);
    if !no.is_empty() {
        return Err(stop(format!("this cannot begin:\n  {}", no.join("\n  "))));
    }
    let started = |all: &All| {
        let no = || stop("no core answers").fix("kermanich doctor, on a member");
        Start::of(all, &how.without).ok_or_else(no)
    };
    let mut start = started(&all)?;
    if goal == Goal::Back && left(&goal, &all).is_empty() {
        return Ok((nothing_from_before(&all).map_err(stop)?, 0));
    }
    let mut plan = show_plan(&goal, &all);
    let nothing = left(&goal, &all).is_empty();
    let care = match goal {
        Goal::Forward(_) if !nothing => Some(Care::of(&goal, &all, u.without_backup.as_deref())?),
        _ => None,
    };
    let mut backup = None;
    if let Some(c) = &care {
        if c.looks() {
            backup = Some(care::look(&site, &all, false, since).await);
        }
        plan += &format!("\n{}\n", c.line(backup.as_ref()));
    }
    if how.plan {
        return Ok((plan, 0));
    }
    // Nobody has to say yes to what cannot begin.
    let mut needed = false;
    if care == Some(Care::Backup) {
        match backup {
            Some(Err(f)) => return Err(care::no_backup(&f)),
            Some(Ok(r)) => needed = !matches!(r, Ready::Good { .. }),
            None => {}
        }
    }
    if !nothing {
        agreed(&plan, how.yes)?;
    }
    if needed {
        let made = care::look(&site, &all, true, since).await.map_err(|f| care::no_backup(&f))?;
        if let Ready::Good { name, .. } | Ready::Made { name, .. } = made {
            tell(since, format!("the backup is good: {name}"));
        }
        // It took its time, and nobody has watched the machines meanwhile.
        all = look_first(&site, &goal, since).await;
        let no = reasons(&goal, &all, &how.without);
        if !no.is_empty() {
            return Err(stop(format!("this cannot begin any more:\n  {}", no.join("\n  "))));
        }
        start = started(&all)?;
    }
    let mut why = care::kept(&all);
    if goal == Goal::Back && why.is_some() {
        // The core from before does not know this. While the new one leads, it can still be written down.
        let _ = noted(why.take(), since).await;
    }
    match &care {
        Some(Care::Without(w)) => why = Some(w.clone()),
        Some(Care::Backup | Care::Tests) => why = None,
        _ => {}
    }
    if nothing {
        why = noted(why, since).await;
    }
    let expects = |cpu: &str, why: &Option<String>| {
        let m = goal.brings(cpu)?;
        Some(Awaits { name: m.program.name.clone(), id: m.id(), without_backup: why.clone() })
    };
    for (n, s) in &all {
        let Ok(s) = s else { continue };
        let to = expects(&s.machine.cpu, &why);
        // Somebody may have brought the same programs with `setup`. Then only an older note is wrong.
        if s.machine.awaits == to || nothing && s.machine.awaits.is_none() {
            continue;
        }
        expect(&site, n, to)
            .await
            .map_err(|e| stop(format!("{n}: {e}")).fix("run the same command again"))?;
    }
    if nothing {
        return Ok((plan, 0));
    }
    let done = go(&site, &goal, &start, &programs, since).await;
    let (said, next) = match goal {
        Goal::Forward(_) => (
            "Every machine has the new release. Look at it for a while. Then:\n\n  kermanich upgrade finish\n\n\
             Until then `kermanich upgrade back` leads back.\n",
            "repair it and run the same command again, or `kermanich upgrade back`",
        ),
        Goal::Back => {
            ("Every machine has the release from before.\n", "repair it and run the same command again")
        }
    };
    match done {
        Ok(()) => {
            if why.is_some() && noted(why, since).await.is_none() {
                // Without this the same command, given again, writes it once more.
                for (n, s) in &all {
                    let Ok(s) = s else { continue };
                    if let Err(e) = expect(&site, n, expects(&s.machine.cpu, &None)).await {
                        tell(since, format!("{n}: {e}"));
                    }
                }
            }
            programs.done();
            let forward = matches!(goal, Goal::Forward(_));
            Ok((said.to_owned() + &if forward { pages(&all) } else { String::new() }, 0))
        }
        Err(f) if f.fix.is_empty() => Err(f.fix(next)),
        Err(f) => Err(f),
    }
}
async fn expect(site: &Site, n: &str, to: Option<Awaits>) -> Result<(), String> {
    let words = to.map_or(String::new(), |a| {
        let why = a.without_backup.map_or(String::new(), |w| format!(" {}", care::hex(&w)));
        format!(" {} {}{why}", a.name, a.id)
    });
    site.tool(n, &format!("machine expect{words}"), 60).await.map(drop)
}
/// Writes into the audit log why it began without a good backup. Gives the reason back if the core did not take it.
async fn noted(why: Option<String>, since: Instant) -> Option<String> {
    let reason = why?;
    match cluster(ClusterRequest::WithoutBackup { reason: reason.clone() }).await {
        Ok(_) => None,
        Err(f) => {
            tell(
                since,
                format!("the audit log did not take why there was no good backup ({}): {reason}", f.text),
            );
            Some(reason)
        }
    }
}
fn unreached(site: &Site, n: &str, e: &str) -> Fault {
    stop(format!("{n} cannot be reached: {e}")).fix(format!(
        "SSH as {} has to work without a question. --without {n} leaves this machine out",
        site.how.user
    ))
}
/// The new program looks at machines that still have the old ones. It lies beside them and changes nothing.
async fn tool_there(site: &Site, n: &str, goal: &Goal, from: &[PathBuf]) -> Result<(), Fault> {
    let cpu = site.run(n, "uname -m", 20).await.map_err(|e| unreached(site, n, &e))?;
    let done = match (folder_for(from, cpu.trim())?, goal) {
        (Some(f), _) => site.send(n, &f.join("kermanich"), TOOL).await,
        (None, Goal::Forward(_)) => Err(format!("there are no programs for {} in --from", cpu.trim())),
        (None, Goal::Back) => {
            let no = |_| "the tool of the upgrade is not there, so there was none".to_owned();
            site.run(n, &format!("test -x {LIB}/{TOOL}"), 20).await.map(|_| ()).map_err(no)
        }
    };
    done.map_err(|e| stop(format!("{n}: {e}")))
}

/// Before anything is changed. After a restart OpenBao needs some seconds until one of them leads, and that is no fault.
async fn look_first(site: &Arc<Site>, goal: &Goal, since: Instant) -> All {
    let (begun, mut said) = (Instant::now(), false);
    loop {
        let all = site.look().await;
        let cut = cut_off(&all);
        if *goal == Goal::Back || cut.is_empty() || begun.elapsed() > LEADS {
            return all;
        }
        if !said {
            let who: Vec<&str> = cut.iter().map(|(n, _)| n.as_str()).collect();
            let s = LEADS.as_secs();
            tell(
                since,
                format!(
                    "  waiting up to {s} s: the OpenBao of {} sees no member that leads. After a restart that is \
                     normal for some seconds",
                    who.join(", ")
                ),
            );
            said = true;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}
async fn go(
    site: &Arc<Site>,
    goal: &Goal,
    start: &Start,
    from: &Programs,
    since: Instant,
) -> Result<(), Fault> {
    let patience = Duration::from_secs(site.how.patience);
    let (mut ill_since, mut said, mut calm) = (Instant::now(), String::new(), false);
    let mut restarts: Option<BTreeMap<_, u32>> = None;
    // A step that changes nothing must not be tried for ever.
    let (mut tries, mut hands): (BTreeMap<(String, Part), u32>, _) = (BTreeMap::new(), 0);
    loop {
        let all = site.look().await;
        let now = restarts_of(&all);
        let again = restarts.iter().flatten().find(|(k, n)| now.get(*k).is_some_and(|x| x > *n));
        let next = next(goal, start, &all, again.map(|a| a.0));
        restarts = Some(now);
        match next {
            Next::Wait(why) => {
                calm = false;
                let why = clean(&why);
                if ill_since.elapsed() > patience {
                    let s = patience.as_secs();
                    return Err(stop(format!("stopped, because this did not end within {s} s: {why}")));
                }
                if why != said {
                    tell(since, format!("  waiting: {why}"));
                    said = why;
                }
                tokio::time::sleep(Duration::from_secs(1)).await;
                continue;
            }
            // Once well is not enough: a program may fall over again and again.
            _ if !calm => {
                calm = true;
                tokio::time::sleep(Duration::from_secs(4)).await;
                continue;
            }
            Next::Done => return same(site, since).await,
            Next::HandOver(n) => {
                tell(since, format!("{n} hands the lead over"));
                if let Err(e) = site.tool(&n, "machine hand-over", 60).await {
                    tell(since, format!("  {e}"));
                }
                hands += 1;
                if hands > 5 {
                    return Err(stop(format!("no other member takes the lead from {n}")));
                }
            }
            Next::Do(s) => {
                let what = format!("{}: {}", s.machine, s.part.name());
                let t = tries.entry((s.machine.clone(), s.part)).or_default();
                *t += 1;
                if *t > 2 {
                    return Err(stop(format!("{what}: still not as it should be after two tries")));
                }
                tell(since, &what);
                step(site, goal, &s, &all, from).await.map_err(|e| stop(format!("{what}: {e}")))?;
                let after = site.look().await;
                if let (Ok(a), Ok(b)) = (&all[&s.machine], &after[&s.machine]) {
                    let (a, b) = (&a.machine.holders, &b.machine.holders);
                    let same = a.iter().filter(|(p, t)| b.get(p) == Some(*t)).count();
                    tell(since, format!("  in place. {same} of {} running copies went on", a.len()));
                }
                // Our own restarts do not count.
                restarts = Some(restarts_of(&after));
            }
        }
        (calm, ill_since, said) = (false, Instant::now(), String::new());
    }
}
async fn step(site: &Site, goal: &Goal, s: &Step, all: &All, from: &Programs) -> Result<(), String> {
    let (m, part) = (&s.machine, s.part.name());
    if *goal == Goal::Back {
        return site.tool(m, &format!("machine back {part}"), 300).await.map(|_| ());
    }
    let cpu = &all[m].as_ref().map_err(Clone::clone)?.machine.cpu;
    let folder = folder_for(&from.folders, cpu).map_err(|f| f.text)?.ok_or("there are no programs for it")?;
    let manifest = Manifest::read(&folder).map_err(|f| f.text)?.ok_or("its manifest is gone")?;
    let mut files: Vec<PathBuf> = s.part.programs_in(&manifest).iter().map(|p| folder.join(p)).collect();
    if s.part == Part::Secrets {
        // Without it the machine gets it from the internet. Setup knows its checksum.
        files.extend(kermanich_setup::openbao_archive(cpu).map(|f| folder.join(f)).filter(|f| f.is_file()));
    }
    if s.part == Part::Agent {
        files.extend(kermanich_setup::upgrade::gobgp_archives(&folder, cpu));
        files.extend(kermanich_setup::upgrade::restic_program(&folder, cpu));
        files.extend(Some(folder.join(kermanich_setup::PROXY)).filter(|f| f.is_file()));
    }
    files.push(folder.join(MANIFEST));
    for f in files {
        let name = f.file_name().unwrap_or_default().to_string_lossy().into_owned();
        site.send(m, &f, &format!("incoming/{name}")).await?;
    }
    let origin = from.origin.replace(|c: char| !c.is_ascii_alphanumeric() && !" .,-".contains(c), "");
    site.tool(m, &format!("machine replace {part} {LIB}/incoming --origin '{origin}'"), 900).await?;
    if s.part == Part::Agent {
        site.run(m, &format!("rm -rf {LIB}/incoming"), 30).await?;
    }
    Ok(())
}
/// Members with the same revision must have the same content.
async fn same(site: &Arc<Site>, since: Instant) -> Result<(), Fault> {
    let mut seen: BTreeMap<String, (String, String)> = BTreeMap::new();
    let mut compared = BTreeSet::new();
    let members: Vec<String> = cores(&site.look().await).map(|(n, _)| n.clone()).collect();
    for _ in 0..5 {
        for n in &members {
            let t = site.tool(n, "member check", 120).await.map_err(|e| stop(format!("{n}: {e}")))?;
            let w: Vec<&str> = t.split_whitespace().collect();
            let [_, revision, hash] = w[..] else { return Err(stop(format!("{n}: {t}"))) };
            match seen.get(revision) {
                Some((other, h)) if h != hash => {
                    let text = format!("{other} and {n} have different contents at revision {revision}");
                    return Err(stop(text).fix("one of them is damaged. Do not finish the upgrade"));
                }
                Some((other, _)) if other != n => compared.extend([other.clone(), n.clone()]),
                Some(_) => {}
                None => {
                    seen.insert(revision.into(), (n.clone(), hash.into()));
                }
            }
        }
        if compared.len() == members.len() || members.len() == 1 {
            break;
        }
    }
    match compared.len() {
        0 if members.len() == 1 => {}
        0 => tell(since, "the store changes too fast to compare the members"),
        n => tell(since, format!("{n} of {} members were compared and have the same content", members.len())),
    }
    Ok(())
}

async fn finishes(site: &Arc<Site>, all: &All, since: Instant) -> Out {
    let no = unfinished(all, &site.how.without);
    if !no.is_empty() {
        return Err(stop(format!("this cannot be finished yet:\n  {}", no.join("\n  "))));
    }
    let Some((member, c)) = cores(all).next() else { return Err(stop("no core answers")) };
    let name = Program::this().name;
    if c.format < FORMAT {
        let plan = format!(
            "All {} machines, their agents and engines have programs of release {name} that read format {FORMAT}. The \
             store has format {}, and from now on format {FORMAT} may be written.\nTHIS ENDS THE WAY BACK: the programs from before will refuse to start on this store.\n",
            all.len(),
            c.format
        );
        if site.how.plan {
            return Ok((plan, 0));
        }
        agreed(&plan, site.how.yes)?;
        let raise = site.tool(member, &format!("machine raise {FORMAT}"), 60).await;
        raise.map_err(|e| stop(format!("{member}: {e}")))?;
        tell(since, format!("the store may hold format {FORMAT}"));
    }
    for n in site.hosts.keys().filter(|_| !site.how.plan) {
        let tidy = site.tool(n, "machine tidy", 60).await;
        tidy.map_err(|e| stop(format!("{n}: {e}")).fix("run `kermanich upgrade finish` again"))?;
    }
    Ok((format!("Finished. The installation has release {name}.\n"), 0))
}
