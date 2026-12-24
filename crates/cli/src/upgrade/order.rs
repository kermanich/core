//! What to do next, from what all machines say. Nothing here touches a machine.
use kermanich_proto::{
    cluster::{MemberView, NodeView},
    version::Program,
};
use kermanich_setup::{
    bundle::Manifest,
    upgrade::{Installed, Machine, Part, Way},
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// What the core of one machine says about the cluster.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Core {
    pub members: Vec<MemberView>,
    pub nodes: Vec<NodeView>,
    pub settled: bool,
    pub format: u32,
    /// Members, agents and engines that it knows of and that cannot read the newest format, in words.
    #[serde(default)]
    pub behind: Vec<String>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Seen {
    pub machine: Machine,
    /// `None`: it has no core.
    pub core: Option<Result<Core, String>>,
}
/// Every machine, and what it says or why it says nothing.
pub type All = BTreeMap<String, Result<Seen, String>>;

#[derive(Clone, Debug, PartialEq)]
pub enum Goal {
    /// New programs by processor.
    Forward(BTreeMap<String, Manifest>),
    /// The ones from before.
    Back,
}
impl Goal {
    pub fn brings(&self, cpu: &str) -> Option<&Manifest> {
        match self {
            Goal::Forward(to) => to.get(cpu),
            Goal::Back => None,
        }
    }
}
#[derive(Clone, Debug, PartialEq)]
pub struct Step {
    pub machine: String,
    pub part: Part,
}
#[derive(Debug, PartialEq)]
pub enum Next {
    Done,
    /// Nothing may be touched until this is over.
    Wait(String),
    /// This machine leads, and is next.
    HandOver(String),
    Do(Step),
}
/// What was there when the command began. It has to be there after every step too.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Start {
    members: usize,
    /// Members with a vote.
    voters: BTreeSet<String>,
    without: Vec<String>,
    ready: BTreeSet<String>,
    settled: bool,
}

pub fn cores(all: &All) -> impl Iterator<Item = (&String, &Core)> {
    all.iter().filter_map(|(n, s)| Some((n, s.as_ref().ok()?.core.as_ref()?.as_ref().ok()?)))
}
fn leads(c: &Core) -> impl Iterator<Item = &String> {
    c.members.iter().filter(|m| m.leads).map(|m| &m.name)
}
/// What the member says that leads. Any other one may know an old list.
fn chief(all: &All) -> Option<&Core> {
    let own = cores(all).find(|(n, c)| leads(c).any(|l| l == *n));
    own.or_else(|| cores(all).find(|(_, c)| leads(c).next().is_some())).map(|x| x.1)
}
/// `None` also while two members answer differently. One without a vote is not asked: its list can be from before it
/// was taken in.
pub fn leader(all: &All) -> Option<String> {
    let silent = |n: &String| {
        let own = cores(all).filter(|(l, c)| *l != n && leads(c).any(|x| x == *l));
        own.flat_map(|(_, c)| &c.members).any(|m| m.name == *n && !m.votes)
    };
    let said: BTreeSet<&String> =
        cores(all).filter(|(n, _)| !silent(n)).flat_map(|(_, c)| leads(c)).collect();
    if said.len() == 1 { said.into_iter().next().cloned() } else { None }
}
pub fn restarts_of(all: &All) -> BTreeMap<(String, String), u32> {
    let units =
        all.iter().flat_map(|(n, s)| s.iter().flat_map(move |s| s.machine.units.iter().map(move |u| (n, u))));
    units.map(|(n, u)| ((n.clone(), u.name.clone()), u.restarts)).collect()
}
impl Start {
    pub fn of(all: &All, without: &[String]) -> Option<Start> {
        let c = chief(all).or_else(|| cores(all).next().map(|x| x.1))?;
        let ready = c.nodes.iter().filter(|n| n.state == "ready" && !without.contains(&n.name));
        Some(Start {
            members: c.members.len(),
            voters: c.members.iter().filter(|m| m.votes).map(|m| m.name.clone()).collect(),
            without: without.to_vec(),
            ready: ready.map(|n| n.name.clone()).collect(),
            settled: cores(all).all(|(_, c)| c.settled),
        })
    }
}
pub fn part_of(m: &Machine, p: Part) -> Option<&Installed> {
    match p {
        Part::Secrets => None,
        Part::Services => m.services.as_ref(),
        Part::Agent => m.agent.as_ref(),
    }
}
/// It runs a program that was replaced: a step was cut off before the restart.
fn stale(m: &Machine, p: Part) -> bool {
    let of = |unit: &str| match unit {
        "openbao" => Part::Secrets,
        "kermanich-node" => Part::Agent,
        _ => Part::Services,
    };
    m.units.iter().any(|u| u.stale && of(&u.name) == p)
}

/// All steps that are left, in their order.
pub fn left(goal: &Goal, all: &All) -> Vec<Step> {
    let leads = leader(all);
    let open = |m: &Machine| m.openbao.as_ref().is_some_and(|o| o.1 == "Active");
    let todo = |m: &Machine, p: Part| match goal {
        Goal::Forward(_) if p == Part::Secrets => m.openbao.as_ref().is_some_and(|o| !o.0) || stale(m, p),
        Goal::Forward(to) => {
            part_of(m, p).is_some_and(|i| to.get(&m.cpu).is_none_or(|t| t.id() != i.id) || stale(m, p))
        }
        Goal::Back => part_of(m, p).is_some_and(|i| i.before.is_some()),
    };
    // Back goes the other way round, so that no agent is newer than the core then either.
    let parts: &[Part] = match goal {
        Goal::Forward(_) => &[Part::Secrets, Part::Services, Part::Agent],
        Goal::Back => &[Part::Agent, Part::Services],
    };
    let mut steps = vec![];
    for p in parts {
        let mut some: Vec<(bool, &String)> = vec![];
        for (n, s) in all {
            let Ok(s) = s else { continue };
            if todo(&s.machine, *p) {
                // OpenBao wants the same order: whoever takes over must not be older than the one before.
                let last = if *p == Part::Secrets { open(&s.machine) } else { leads.as_ref() == Some(n) };
                some.push((last, n));
            }
        }
        some.sort();
        steps.extend(some.into_iter().map(|(_, n)| Step { machine: n.clone(), part: *p }));
    }
    steps
}

/// Members that only listen: they have no vote now, and had none at the start. No majority needs them, so their
/// programs can be replaced whatever their stores say. A member that counts and has lost touch still has its vote, so
/// it is never one of these. Only the member that leads can tell, and only while nobody with a vote names another one.
fn listeners(start: &Start, all: &All) -> BTreeSet<String> {
    let Some(l) = leader(all) else { return BTreeSet::new() };
    let Some((_, c)) = cores(all).find(|(n, _)| **n == l) else { return BTreeSet::new() };
    let only = c.members.iter().filter(|m| !m.votes && !start.voters.contains(&m.name));
    only.map(|m| m.name.clone()).collect()
}

#[derive(Default)]
struct Ills {
    /// What is wrong, and on which machine if that is known.
    bad: Vec<(Option<String>, String)>,
    /// Listeners whose store does not work or is not whole, and why. Nothing is in danger by that.
    empty: Vec<(String, String)>,
}
impl Ills {
    fn all(self) -> impl Iterator<Item = (Option<String>, String)> {
        self.bad.into_iter().chain(self.empty.into_iter().map(|(n, t)| (Some(n), t)))
    }
}
/// Members whose OpenBao sees nobody that leads, and what a person reads about each.
pub fn cut_off(all: &All) -> Vec<(&String, String)> {
    let one = |(n, s): (_, &Result<Seen, String>)| {
        let silent = s.as_ref().ok()?.machine.cut_off.as_ref()?;
        let who: Vec<String> = silent.iter().map(|a| a.to_string()).collect();
        let no = match who.is_empty() {
            true => String::new(),
            false => format!(", and gets no connection to port 8201 of {}", who.join(", ")),
        };
        Some((n, format!("its OpenBao sees no member that leads{no}")))
    };
    all.iter().filter_map(one).collect()
}
fn ill(start: &Start, all: &All) -> Ills {
    let (mut bad, mut empty) = (vec![], vec![]);
    let listen = listeners(start, all);
    bad.extend(cut_off(all).into_iter().map(|(n, t)| (Some(n.clone()), t)));
    for (n, s) in all {
        let mut no = |t: String| bad.push((Some(n.clone()), t));
        let s = match s {
            Ok(s) => s,
            Err(e) => {
                no(format!("it cannot be asked: {e}"));
                continue;
            }
        };
        s.machine.units.iter().filter(|u| !u.active).for_each(|u| no(format!("{} does not run", u.name)));
        if let Some((_, h)) = s.machine.openbao.as_ref().filter(|o| !["Active", "Standby"].contains(&&*o.1)) {
            no(format!("OpenBao: {h}"));
        }
        // What the courier says then is only what follows from it.
        if let Some(e) = s.machine.courier.as_ref().filter(|_| s.machine.cut_off.is_none()) {
            no(format!("the courier: {e}"));
        }
        if let Some(Err(e)) = &s.core {
            match listen.contains(n) {
                true => empty.push((n.clone(), format!("the core: {e}"))),
                false => no(format!("the core: {e}")),
            }
        }
    }
    let Some(c) = chief(all) else {
        bad.push((None, "no member of the store leads".into()));
        return Ills { bad, empty };
    };
    if c.members.len() != start.members {
        bad.push((None, format!("the store has {} members, and had {}", c.members.len(), start.members)));
    }
    let newest = c.members.iter().filter_map(|m| m.applied).map(|a| a.0).max().unwrap_or_default();
    let behind = |m: &MemberView| match m.applied {
        None => Some("the store has not heard from it".to_owned()),
        Some((_, ago)) if ago > 5_000 => Some(format!("silent in the store for {} s", ago / 1000)),
        Some((at, _)) if at + 100 < newest => Some(format!("{} records behind", newest - at)),
        _ => None,
    };
    let there = || c.members.iter().filter(|m| !start.without.contains(&m.name));
    // One or three members with a vote take two more once both have everything. One alone goes on listening.
    let whole = there().filter(|m| listen.contains(&m.name) && behind(m).is_none()).count();
    let grows = whole >= 2 && [1, 3].contains(&c.members.iter().filter(|m| m.votes).count());
    for m in there() {
        let vote = || Some("it does not vote in the store yet".to_owned());
        match listen.contains(&m.name) {
            true => {
                let why = behind(m).or_else(|| grows.then(vote).flatten());
                empty.extend(why.map(|t| (m.name.clone(), t)));
            }
            false => {
                let why = if m.votes { behind(m) } else { vote() };
                bad.extend(why.map(|t| (Some(m.name.clone()), t)));
            }
        }
    }
    for name in &start.ready {
        match c.nodes.iter().find(|n| n.name == *name) {
            Some(n) if n.state == "ready" => {}
            Some(n) => bad.push((Some(name.clone()), format!("the node is {}: {}", n.state, n.why))),
            None => bad.push((None, format!("the node {name} is gone"))),
        }
    }
    if start.settled && !c.settled {
        bad.push((None, "not everything is ready any more (`kermanich status` names it)".into()));
    }
    Ills { bad, empty }
}
/// The steps that may give listeners a whole store: their OpenBao and their core. Their agents have time.
fn heals<'a>(left: &'a [Step], ills: &'a Ills) -> impl Iterator<Item = &'a Step> {
    let of = |s: &&Step| s.part != Part::Agent && ills.empty.iter().any(|(n, _)| *n == s.machine);
    left.iter().filter(of)
}

/// `again`: machine and service that systemd had to start once more since the last look.
pub fn next(goal: &Goal, start: &Start, all: &All, again: Option<&(String, String)>) -> Next {
    let (mut ills, left) = (ill(start, all), left(goal, all));
    if let Some((m, u)) = again {
        ills.bad.push((Some(m.clone()), format!("{u} ended, and systemd started it again")));
    }
    if *goal == Goal::Back {
        // They get back what they had. The programs of before may be the reason why they have nothing.
        ills.empty.clear();
    }
    if ills.bad.is_empty() {
        // However many there are, all members that count are well, and nothing of these is touched before.
        if let Some(s) = heals(&left, &ills).next() {
            return Next::Do(s.clone());
        }
    }
    let bad: Vec<_> = ills.all().collect();
    if !bad.is_empty() {
        // While one machine is ill only the work on this one goes on: it may be what heals it. With two, a
        // wrong step could take the majority.
        let who: BTreeSet<&String> = bad.iter().filter_map(|b| b.0.as_ref()).collect();
        // New programs do not bring a member of OpenBao back to the others.
        let cut = *goal != Goal::Back && !cut_off(all).is_empty();
        let own = left.iter().find(|s| !cut && who.len() == 1 && who.contains(&s.machine));
        return match own {
            Some(s) => Next::Do(s.clone()),
            None => {
                let text = |(n, t): &(Option<String>, String)| match n {
                    Some(n) => format!("{n}: {t}"),
                    None => t.clone(),
                };
                Next::Wait(bad.iter().map(text).collect::<Vec<_>>().join("; "))
            }
        };
    }
    let Some(s) = left.first() else { return Next::Done };
    if s.part == Part::Services && start.members > 1 {
        let votes = |c: &Core| c.members.iter().filter(|m| m.votes).count();
        match leader(all) {
            None => return Next::Wait("two members name different leaders".into()),
            // Nobody else can lead while it is the only one with a vote.
            Some(l) if l == s.machine && chief(all).is_some_and(|c| votes(c) > 1) => {
                return Next::HandOver(l);
            }
            Some(_) => {}
        }
    }
    Next::Do(s.clone())
}

/// Why this must not begin.
pub fn reasons(goal: &Goal, all: &All, without: &[String]) -> Vec<String> {
    let mut no = BTreeSet::new();
    let format = cores(all).map(|(_, c)| c.format).max();
    // What the way back would bring and cannot read the store, and where.
    let mut old: BTreeMap<(&String, u32), BTreeSet<&str>> = BTreeMap::new();
    for (n, s) in all {
        let Ok(s) = s else { continue };
        let m = &s.machine;
        // A machine that only is a node does not have to know its name.
        if m.name != *n && (m.member || !m.name.is_empty()) {
            no.insert(format!(
                "{n}: SSH led to the machine `{}`. --at {n}=<host> names the right one",
                m.name
            ));
        }
        if m.free_mib < 1024 {
            no.insert(format!("{n}: {} MiB are free in /usr/local/lib, and 1024 are needed", m.free_mib));
        }
        for p in [Part::Services, Part::Agent] {
            let Some(i) = part_of(m, p) else { continue };
            match goal {
                Goal::Forward(to) => forward(n, m, p, i, to, format, &mut no),
                Goal::Back => {
                    let late = i.before.as_ref().filter(|b| format.is_some_and(|f| f > b.format));
                    if let Some(b) = late {
                        old.entry((&b.name, b.format)).or_default().insert(n.as_str());
                    }
                }
            }
        }
    }
    for ((name, reads), who) in old {
        let who = who.into_iter().collect::<Vec<_>>().join(", ");
        no.insert(format!(
            "the upgrade was finished: the store has format {}, and release {name}, which {who} would get back, reads \
             up to {reads}. Only a backup from before leads back",
            format.unwrap_or_default(),
        ));
    }
    if *goal != Goal::Back {
        let cut = cut_off(all);
        let members = all.values().flatten().filter(|s| s.machine.member).count();
        if !cut.is_empty() && cut.len() == members {
            no.insert(
                "no member of OpenBao leads, so no secret can be stored. `kermanich doctor` on each member says \
                 why"
                    .into(),
            );
        } else {
            no.extend(cut.into_iter().map(|(n, t)| {
                format!(
                    "{n}: {t}. Open 8201/tcp between all members, and look with `kermanich doctor` on {n}. \
                     `--without {n}` leaves this member out"
                )
            }));
        }
    }
    if *goal == Goal::Back && format.is_none() {
        no.insert(
            "no core says which format the store has, so nobody knows whether the way back is open".into(),
        );
    }
    if let Some(c) = chief(all).or_else(|| cores(all).next().map(|x| x.1)) {
        let votes = c.members.iter().filter(|m| m.votes).count();
        let away = c.members.iter().filter(|m| m.votes && without.contains(&m.name)).count();
        // One more is away while it is replaced.
        if away > 0 && votes < away + 1 + votes / 2 + 1 {
            no.insert("without this member there would be no majority while another one restarts".into());
        }
    }
    no.into_iter().collect()
}
fn forward(
    n: &str,
    m: &Machine,
    p: Part,
    i: &Installed,
    to: &BTreeMap<String, Manifest>,
    format: Option<u32>,
    no: &mut BTreeSet<String>,
) {
    let Some(t) = to.get(&m.cpu) else {
        no.insert(format!("{n}: there are no programs for {} in --from", m.cpu));
        return;
    };
    let (p, t, is) = (p.name(), &t.program, &i.program);
    if is.newer_than(t) {
        no.insert(format!(
            "{n}: the {p} has release {}, which is newer than {}. Only `kermanich upgrade back` leads back",
            is.name, t.name
        ));
    } else if !is.works_with(t) {
        no.insert(format!(
            "{n}: the {p} has release {}. Take every release between it and {} first: only neighbours work \
             together",
            is.name, t.name
        ));
    }
    if let Some(f) = format.filter(|f| *f > t.format) {
        no.insert(format!("the store has format {f}, and release {} reads up to {}", t.name, t.format));
    }
    if is.release < t.release && format.is_some_and(|f| f < is.format) {
        // Otherwise the way back would lead over two releases.
        no.insert(format!("the upgrade to {} is not finished: `kermanich upgrade finish`", is.name));
    }
}
/// Parts whose programs are not those of the others, although the release may have the same number: an upgrade
/// from one build to another broke off. Only machines with the same kind of processor can be compared.
fn others(all: &All) -> Vec<String> {
    let mut by_cpu: BTreeMap<&str, Vec<(&String, Part, &Installed)>> = BTreeMap::new();
    for (n, s) in all {
        let Ok(s) = s else { continue };
        let parts = [Part::Services, Part::Agent].into_iter();
        let parts = parts.filter_map(|p| Some((n, p, part_of(&s.machine, p)?)));
        by_cpu.entry(&s.machine.cpu).or_default().extend(parts);
    }
    let mut no = vec![];
    for parts in by_cpu.values() {
        // What was replaced is newer than what was not, also when most machines are still behind.
        let weight = |id: &str| {
            let same = parts.iter().filter(|(_, _, i)| i.id == id);
            (same.clone().filter(|(_, _, i)| i.before.is_some()).count(), same.count())
        };
        let Some((_, _, newest)) = parts.iter().max_by_key(|(_, _, i)| weight(&i.id)) else { continue };
        for (n, p, i) in parts.iter().filter(|(_, _, i)| i.id != newest.id) {
            no.push(format!(
                "{n}: the {} has other programs than the rest ({} {}, and not {} {}). The same `kermanich \
                 upgrade` again replaces what is behind",
                p.name(),
                i.program.name,
                i.id,
                newest.program.name,
                newest.id
            ));
        }
    }
    no
}
/// What a program says about itself that is not enough for the new format. The programs of two builds can have the same
/// release and the same name, so the format is what counts.
fn too_old(p: &Program) -> Option<String> {
    let this = Program::this();
    if p.release != this.release {
        return Some(format!("release {}", p.name));
    }
    (p.format < this.format).then(|| format!("{} of a build that reads formats up to {}", p.name, p.format))
}
/// Why the new format may not be allowed yet.
pub fn unfinished(all: &All, without: &[String]) -> Vec<String> {
    let mut no = BTreeSet::new();
    for (n, s) in all {
        let Ok(s) = s else { continue };
        for p in [Part::Services, Part::Agent] {
            if let Some(old) = part_of(&s.machine, p).and_then(|i| too_old(&i.program)) {
                no.insert(format!("{n}: the {} has {old}", p.name()));
            }
            let Some(a) = &s.machine.awaits else { continue };
            if let Some(i) = part_of(&s.machine, p).filter(|i| i.id != a.id) {
                no.insert(format!(
                    "{n}: the {} has not got {} ({}) yet, it has {} ({}). The same `kermanich upgrade` again brings it",
                    p.name(),
                    a.name,
                    a.id,
                    i.program.name,
                    i.id
                ));
            }
        }
        for u in s.machine.units.iter().filter(|u| u.stale) {
            no.insert(format!(
                "{n}: {} still runs the program from before. The same `kermanich upgrade` again restarts it",
                u.name
            ));
        }
    }
    for n in cores(all).next().into_iter().flat_map(|(_, c)| &c.nodes) {
        if let Some(old) = too_old(&n.program).filter(|_| n.state != "joining") {
            no.insert(format!("{}: its agent said last that it has {old}", n.name));
        }
    }
    // The same once more from the one that leads, and the engines too. It asks everybody again before it takes the order.
    let known = |t: &&String| {
        !no.iter().any(|n| t.contains(&format!("agent of {} ", n.split(':').next().unwrap_or(""))))
    };
    let more: Vec<String> = chief(all).iter().flat_map(|c| &c.behind).filter(known).cloned().collect();
    no.extend(more);
    no.extend(others(all));
    no.extend(without.iter().map(|n| format!("{n} was left out: upgrade it, or remove it")));
    let start = Start::of(all, without).unwrap_or_default();
    no.extend(ill(&start, all).all().map(|(n, t)| n.map_or(t.clone(), |n| format!("{n}: {t}"))));
    no.into_iter().collect()
}

/// What people who installed the root of a machine have to know. Empty: nobody can have done so.
pub fn pages(all: &All) -> String {
    let own: Vec<&str> = all
        .iter()
        .filter(|(_, s)| s.as_ref().is_ok_and(|s| s.machine.own_root))
        .map(|(n, _)| n.as_str())
        .collect();
    if own.is_empty() {
        return String::new();
    }
    format!(
        "\nCertificates of pages: today {} with a root of its own (/var/lib/kermanich-node/edge-ca.pem). This\n\
         release has one root for all machines. It is not used until you say so, so browsers notice nothing now.\n\
         It is made after `kermanich upgrade finish`: then install it wherever you installed one of a machine, and switch.\n\
         `kermanich authority` shows both commands. Domains with a certificate of a public authority are not concerned.\n",
        match own.as_slice() {
            [one] => format!("{one} signs"),
            l => format!("each of {} signs", l.join(", ")),
        }
    )
}
/// What `back` says when no machine has programs from before. Only one case is good: they are in place already. A script
/// must not take the others for a way back that worked.
pub fn nothing_from_before(all: &All) -> Result<String, String> {
    if let Some((n, e)) = all.iter().find_map(|(n, s)| Some((n, s.as_ref().err()?))) {
        return Err(format!("{n} does not say whether it has programs from before: {e}"));
    }
    match all.values().flatten().filter_map(|s| s.machine.way).max() {
        Some(Way::Finished) => {
            Err("the upgrade was finished, there is no way back. Only a backup from before leads back".into())
        }
        Some(Way::Used) => Ok("Every machine has the release from before already.\n".into()),
        None => Err(
            "no machine has programs from before an upgrade, so there is no way back. Either there was no \
                     upgrade, or it was finished. Only a backup from before leads back"
                .into(),
        ),
    }
}

pub fn show_plan(goal: &Goal, all: &All) -> String {
    let leads = leader(all);
    let name = |p: &Option<Installed>| p.as_ref().map_or("-".to_owned(), |i| i.program.name.clone());
    let mut rows = vec![["MACHINE", "ROLE", "CORE", "AGENT", "OPENBAO"].map(str::to_owned).to_vec()];
    for (n, s) in all {
        let Ok(s) = s else {
            rows.push(vec![n.clone(), "does not answer".into()]);
            continue;
        };
        let m = &s.machine;
        let role = match m.member {
            true if leads.as_ref() == Some(n) => "leads",
            true => "member",
            false => "node",
        };
        let bao = m.openbao.as_ref().map_or("-".to_owned(), |o| o.1.clone());
        rows.push(vec![n.clone(), role.into(), name(&m.services), name(&m.agent), bao]);
    }
    let mut t = crate::show::table(&rows);
    let mut steps = left(goal, all);
    if steps.is_empty() {
        return t + "\nNothing is left to do.\n";
    }
    let ills = Start::of(all, &[]).map(|s| ill(&s, all)).unwrap_or_default();
    let first: Vec<Step> = heals(&steps, &ills).cloned().collect();
    if matches!(goal, Goal::Forward(_)) && !first.is_empty() {
        steps.retain(|s| !first.contains(s));
        steps.splice(0..0, first);
        let who: BTreeSet<&str> = ills.empty.iter().map(|x| x.0.as_str()).collect();
        t += &format!(
            "\nNOT A MEMBER YET: {}. It was taken in, and never got the whole store, so it has no vote and nothing \
             depends on it.\nThe new release repairs that. So its core comes first, and the members that have the \
             store stay up until it has everything.\nUntil then the store has fewer copies than it seems.\n",
            who.into_iter().collect::<Vec<_>>().join(", ")
        );
    }
    if matches!(goal, Goal::Forward(_)) {
        t += &pages(all);
    }
    t += "\nIn this order, each one only when everything is well after the one before:\n";
    let one = all.values().flatten().filter(|s| s.machine.member).count() == 1;
    for (i, s) in steps.iter().enumerate() {
        let Ok(x) = &all[&s.machine] else { continue };
        let m = &x.machine;
        let (what, note) = match s.part {
            Part::Secrets => ("OpenBao", ", which never goes back"),
            Part::Services if one => {
                ("core, courier, engines, console", ". No core for some seconds, and programs go on")
            }
            Part::Services if leads.as_ref() == Some(&s.machine) => {
                ("core, courier, engines, console", ", after handing the lead over")
            }
            Part::Services => ("core, courier, engines, console", ""),
            Part::Agent => ("node agent", ". Its copies go on"),
        };
        let is = part_of(m, s.part);
        let to = match goal {
            _ if s.part == Part::Secrets => kermanich_setup::BAO_VERSION.to_owned(),
            Goal::Forward(to) => to.get(&m.cpu).map_or_else(String::new, |t| t.program.name.clone()),
            Goal::Back => is.and_then(|i| i.before.as_ref()).map_or_else(String::new, |b| b.name.clone()),
        };
        t += &format!("{:3}. {}: {what} to {to}{note}\n", i + 1, s.machine);
    }
    t += "\nWell means: all services run and stay up, OpenBao is open, every member is up to date and votes, \
          every node that is ready now is ready, and what is settled now is settled. If not, it stops.\n";
    if matches!(goal, Goal::Forward(_)) {
        t += "`kermanich upgrade back` leads back until `kermanich upgrade finish`.\n";
    }
    t
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
