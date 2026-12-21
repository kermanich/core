//! What to do next, from what all machines say. Nothing here touches a machine.
use kermanich_proto::{
    cluster::{MemberView, NodeView},
    version::Program,
};
use kermanich_setup::{
    bundle::Manifest,
    upgrade::{Installed, Machine, Part},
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
    without: Vec<String>,
    ready: BTreeSet<String>,
    settled: bool,
}

pub fn cores(all: &All) -> impl Iterator<Item = (&String, &Core)> {
    all.iter().filter_map(|(n, s)| Some((n, s.as_ref().ok()?.core.as_ref()?.as_ref().ok()?)))
}
/// `None` also while two members answer differently.
fn leader(all: &All) -> Option<String> {
    let leads = |c: &Core| c.members.iter().filter(|m| m.leads).map(|m| m.name.clone()).collect::<Vec<_>>();
    let said: BTreeSet<String> = cores(all).flat_map(|(_, c)| leads(c)).collect();
    if said.len() == 1 { said.into_iter().next() } else { None }
}
pub fn restarts_of(all: &All) -> BTreeMap<(String, String), u32> {
    let units =
        all.iter().flat_map(|(n, s)| s.iter().flat_map(move |s| s.machine.units.iter().map(move |u| (n, u))));
    units.map(|(n, u)| ((n.clone(), u.name.clone()), u.restarts)).collect()
}
impl Start {
    pub fn of(all: &All, without: &[String]) -> Option<Start> {
        let (_, c) = cores(all).next()?;
        let ready = c.nodes.iter().filter(|n| n.state == "ready" && !without.contains(&n.name));
        Some(Start {
            members: c.members.len(),
            without: without.to_vec(),
            ready: ready.map(|n| n.name.clone()).collect(),
            settled: cores(all).all(|(_, c)| c.settled),
        })
    }
}
fn part_of(m: &Machine, p: Part) -> Option<&Installed> {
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

/// What is wrong, and on which machine if that is known.
pub fn ill(start: &Start, all: &All) -> Vec<(Option<String>, String)> {
    let mut bad = vec![];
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
        if let Some(e) = &s.machine.courier {
            no(format!("the courier: {e}"));
        }
        if let Some(Err(e)) = &s.core {
            no(format!("the core: {e}"));
        }
    }
    let Some((_, c)) = cores(all).find(|(_, c)| c.members.iter().any(|m| m.leads)) else {
        bad.push((None, "no member of the store leads".into()));
        return bad;
    };
    if c.members.len() != start.members {
        bad.push((None, format!("the store has {} members, and had {}", c.members.len(), start.members)));
    }
    let newest = c.members.iter().filter_map(|m| m.applied).map(|a| a.0).max().unwrap_or_default();
    for m in c.members.iter().filter(|m| !start.without.contains(&m.name)) {
        let mut no = |t: String| bad.push((Some(m.name.clone()), t));
        match m.applied {
            _ if !m.votes => no("it does not vote in the store yet".into()),
            None => no("the store has not heard from it".into()),
            Some((_, ago)) if ago > 5_000 => no(format!("silent in the store for {} s", ago / 1000)),
            Some((at, _)) if at + 100 < newest => no(format!("{} records behind", newest - at)),
            _ => {}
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
    bad
}

/// `again`: machine and service that systemd had to start once more since the last look.
pub fn next(goal: &Goal, start: &Start, all: &All, again: Option<&(String, String)>) -> Next {
    let (mut bad, left) = (ill(start, all), left(goal, all));
    if let Some((m, u)) = again {
        bad.push((Some(m.clone()), format!("{u} ended, and systemd started it again")));
    }
    if !bad.is_empty() {
        // While one machine is ill only the work on this one goes on: it may be what heals it. With two, a
        // wrong step could take the majority.
        let who: BTreeSet<&String> = bad.iter().filter_map(|b| b.0.as_ref()).collect();
        let own = left.iter().find(|s| who.len() == 1 && who.contains(&s.machine));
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
        match leader(all) {
            None => return Next::Wait("two members name different leaders".into()),
            Some(l) if l == s.machine => return Next::HandOver(l),
            Some(_) => {}
        }
    }
    Next::Do(s.clone())
}

/// Why this must not begin.
pub fn reasons(goal: &Goal, all: &All, without: &[String]) -> Vec<String> {
    let mut no = BTreeSet::new();
    let format = cores(all).map(|(_, c)| c.format).max();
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
                        no.insert(format!(
                            "the upgrade was finished: the store has format {}, and release {} reads up to {}. \
                             Only a backup from before leads back",
                            format.unwrap_or_default(),
                            b.name,
                            b.format
                        ));
                    }
                }
            }
        }
    }
    if *goal == Goal::Back && format.is_none() {
        no.insert(
            "no core says which format the store has, so nobody knows whether the way back is open".into(),
        );
    }
    if let Some((_, c)) = cores(all).next() {
        let away = c.members.iter().filter(|m| without.contains(&m.name)).count();
        // One more is away while it is replaced.
        if away > 0 && c.members.len() - away - 1 < c.members.len() / 2 + 1 {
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
    if is.release > t.release {
        no.insert(format!(
            "{n}: the {p} has release {}, which is newer than {}. `kermanich upgrade back` leads back",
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
/// Why the new format may not be allowed yet.
pub fn unfinished(all: &All, without: &[String]) -> Vec<String> {
    let this = Program::this();
    let mut no = BTreeSet::new();
    for (n, s) in all {
        let Ok(s) = s else { continue };
        for p in [Part::Services, Part::Agent] {
            if let Some(i) = part_of(&s.machine, p).filter(|i| i.program.release != this.release) {
                no.insert(format!("{n}: the {} has release {}", p.name(), i.program.name));
            }
        }
    }
    for n in cores(all).next().into_iter().flat_map(|(_, c)| &c.nodes) {
        if n.program.release != this.release && n.state != "joining" {
            no.insert(format!("{}: its agent said last that it has release {}", n.name, n.program.name));
        }
    }
    no.extend(without.iter().map(|n| format!("{n} was left out: upgrade it, or remove it")));
    let start = Start::of(all, without).unwrap_or_default();
    no.extend(ill(&start, all).into_iter().map(|(n, t)| n.map_or(t.clone(), |n| format!("{n}: {t}"))));
    no.into_iter().collect()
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
    let steps = left(goal, all);
    if steps.is_empty() {
        return t + "\nNothing is left to do.\n";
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
    t += "\nWell means: all services run and stay up, OpenBao is open, every member votes and is up to date, \
          every node that is ready now is ready, and what is settled now is settled. If not, it stops.\n";
    if matches!(goal, Goal::Forward(_)) {
        t += "`kermanich upgrade back` leads back until `kermanich upgrade finish`.\n";
    }
    t
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
