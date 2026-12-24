use super::*;
use kermanich_setup::upgrade::{Awaits, UnitState, Way};

const NEW: &str = "new";
/// Of this release it is what this program is.
fn program(release: u32) -> Program {
    let this = Program::this();
    let format = if release == this.release { this.format } else { release };
    Program { release, name: format!("0.{release}"), format }
}
/// Three members that are nodes, and one machine that only is a node. `b` leads.
struct Sim {
    release: BTreeMap<String, (u32, u32)>,
    bao: BTreeMap<String, bool>,
    leads: String,
    broken: BTreeSet<String>,
    /// Their OpenBao sees nobody that leads.
    cut: BTreeSet<String>,
    /// They never got a copy of the store, because their old program refuses it.
    stuck: BTreeSet<String>,
    /// Those of them that have it now, also after the way back.
    whole: BTreeSet<String>,
    /// With the old program one that is alone in having it loses touch again.
    forgets: bool,
    format: u32,
}
impl Sim {
    fn new(release: u32) -> Sim {
        let names = ["a", "b", "c", "n"].map(str::to_owned);
        Sim {
            release: names.iter().map(|n| (n.clone(), (release, release))).collect(),
            bao: names[..3].iter().map(|n| (n.clone(), true)).collect(),
            leads: "b".into(),
            broken: BTreeSet::new(),
            cut: BTreeSet::new(),
            stuck: BTreeSet::new(),
            whole: BTreeSet::new(),
            forgets: false,
            format: release,
        }
    }
    /// The new program repairs them, and two that are repaired get their votes together.
    fn empty(&self, n: &str) -> bool {
        self.stuck.contains(n) && !self.whole.contains(n) && self.release[n].0 < 2
    }
    fn learns(&mut self, n: &str) {
        self.whole.extend((self.stuck.contains(n) && !self.forgets).then(|| n.to_owned()));
        if self.stuck.len() == 2 && !self.stuck.iter().any(|x| self.empty(x)) {
            self.whole.clone_from(&self.stuck); // They vote now, and that stays.
        }
    }
    fn votes(&self, n: &str) -> bool {
        !self.stuck.contains(n) || self.stuck.len() == 2 && !self.stuck.iter().any(|x| self.empty(x))
    }
    fn look(&self) -> All {
        let members: Vec<MemberView> = ["a", "b", "c"]
            .iter()
            .enumerate()
            .map(|(i, n)| MemberView {
                name: (*n).into(),
                id: i as u64,
                address: format!("10.0.0.{i}:14611"),
                leads: self.leads == *n,
                votes: self.votes(n),
                applied: (!self.empty(n)).then(|| (1000, if self.broken.contains(*n) { 9000 } else { 100 })),
                program: None,
                secrets: None,
            })
            .collect();
        let nodes = self.release.iter().map(|(n, r)| {
            let mut v: NodeView = serde_json::from_value(serde_json::json!({
                "name": n, "id": n, "state": "ready", "why": "", "since": 0, "labels": {}, "copies": 1,
                "cpu_milli": [0, 1], "memory_bytes": [0, 1], "address": "", "boot": "", "fingerprint": "",
                "left": [],
            }))
            .unwrap();
            v.program = program(r.1);
            v
        });
        let core =
            Core { members, nodes: nodes.collect(), settled: true, format: self.format, behind: vec![] };
        let installed = |r: u32| Installed {
            program: program(r),
            id: if r == 2 { NEW.into() } else { format!("{r}") },
            before: (r == 2).then(|| program(1)),
        };
        let one = |(n, r): (&String, &(u32, u32))| {
            let member = n != "n";
            let ok = !self.broken.contains(n);
            let unit =
                |name: &str, active| UnitState { name: name.into(), active, restarts: 0, stale: false };
            let machine = Machine {
                name: n.clone(),
                cpu: "aarch64".into(),
                member,
                services: member.then(|| installed(r.0)),
                agent: Some(installed(r.1)),
                units: vec![unit("kermanich-node", true), unit("kermanich-core", ok)],
                openbao: member.then(|| (self.bao[n], if n == "a" { "Active" } else { "Standby" }.into())),
                cut_off: self.cut.contains(n).then(|| vec![[192, 0, 2, 1].into()]),
                // As one of an older release says it.
                courier: self.cut.contains(n).then(|| "refused the login (307)".into()),
                free_mib: 9999,
                holders: BTreeMap::new(),
                own_root: r.1 == 1,
                test: false,
                awaits: None,
                way: None,
            };
            let ok = ok && !self.empty(n);
            let core = member.then(|| if ok { Ok(core.clone()) } else { Err("away".into()) });
            (n.clone(), Ok(Seen { machine, core }))
        };
        self.release.iter().map(one).collect()
    }
    /// Runs to the end, and says what was done.
    fn run(&mut self, goal: &Goal) -> Vec<String> {
        let start = Start::of(&self.look(), &[]).unwrap();
        let mut done = vec![];
        loop {
            match next(goal, &start, &self.look(), None) {
                Next::Done => return done,
                Next::Wait(w) => {
                    done.push(format!("wait {w}"));
                    return done;
                }
                Next::HandOver(n) => {
                    done.push(format!("over {n}"));
                    self.leads = if n == "a" { "b" } else { "a" }.into();
                }
                Next::Do(s) => {
                    done.push(format!("{} {}", s.machine, s.part.name()));
                    let to = if *goal == Goal::Back { 1 } else { 2 };
                    let r = self.release.get_mut(&s.machine).unwrap();
                    match s.part {
                        Part::Secrets => *self.bao.get_mut(&s.machine).unwrap() = true,
                        Part::Services => r.0 = to,
                        Part::Agent => r.1 = to,
                    }
                }
            }
            assert!(done.len() < 50, "{done:?}");
        }
    }
}
/// A bundle whose ID is `NEW`: the simulated machines say `id`, so it is compared there.
fn forward(s: &Sim) -> Goal {
    let sums = BTreeMap::new();
    let m = Manifest { program: program(2), cpu: "aarch64".into(), sums };
    let _ = s;
    Goal::Forward([("aarch64".to_owned(), m)].into())
}
fn id_of(g: &Goal) -> String {
    let Goal::Forward(m) = g else { unreachable!() };
    m["aarch64"].id()
}

/// The same as `run`, with the real ID in the answers.
fn goes_forward(s: &mut Sim, first: &All) -> Vec<String> {
    steps_forward(s, first, usize::MAX)
}
/// Breaks off after so many steps.
fn steps_forward(s: &mut Sim, first: &All, most: usize) -> Vec<String> {
    let goal = forward(s);
    let id = id_of(&goal);
    let start = Start::of(first, &[]).unwrap();
    let mut done = vec![];
    loop {
        if done.len() == most {
            return done;
        }
        let mut all = s.look();
        for x in all.values_mut().flatten() {
            for i in [&mut x.machine.services, &mut x.machine.agent].into_iter().flatten() {
                if i.id == NEW {
                    i.id.clone_from(&id);
                }
            }
        }
        match next(&goal, &start, &all, None) {
            Next::Done => return done,
            Next::HandOver(n) => {
                done.push(format!("over {n}"));
                s.leads = if n == "a" { "b" } else { "a" }.into();
            }
            Next::Do(x) => {
                done.push(format!("{} {}", x.machine, x.part.name()));
                let r = s.release.get_mut(&x.machine).unwrap();
                match x.part {
                    Part::Secrets => *s.bao.get_mut(&x.machine).unwrap() = true,
                    Part::Services => r.0 = 2,
                    Part::Agent => r.1 = 2,
                }
                s.learns(&x.machine);
            }
            Next::Wait(w) => {
                done.push(format!("wait {w}"));
                return done;
            }
        }
        assert!(done.len() < 30, "{done:?}");
    }
}
#[test]
fn cores_before_agents_and_the_leader_last() {
    let mut s = Sim::new(1);
    s.bao.values_mut().for_each(|b| *b = false);
    let first = s.look();
    let done = goes_forward(&mut s, &first);
    let want = [
        "b secrets",
        "c secrets",
        "a secrets",
        "a services",
        "c services",
        "over b",
        "b services",
        "b agent",
        "c agent",
        "n agent",
        "a agent",
    ];
    assert_eq!(done, want);
}
/// An installation of release 1 that began without an address: whoever joined has nothing, and no vote.
fn stuck(who: &[&str]) -> Sim {
    let mut s = Sim::new(1);
    s.leads = "a".into();
    s.stuck = who.iter().map(|n| (*n).to_owned()).collect();
    s
}
#[test]
fn members_that_never_got_the_store_come_first() {
    let mut s = stuck(&["b", "c"]);
    let first = s.look();
    let plan = show_plan(&forward(&s), &first);
    assert!(plan.contains("NOT A MEMBER YET: b, c."), "{plan}");
    let at = |t: &str| plan.find(t).unwrap_or_else(|| panic!("{t} is not in\n{plan}"));
    assert!(at("1. b: core") < at("2. c: core") && at("2. c: core") < at("3. a: core"));
    let done = goes_forward(&mut s, &first);
    let want =
        ["b services", "c services", "over a", "a services", "a agent", "c agent", "n agent", "b agent"];
    assert_eq!(done, want, "the only one with the store waits until the others have it");
    assert!(!show_plan(&forward(&s), &Sim::new(1).look()).contains("NOT A MEMBER"));
}
/// Two become voters together, so one alone goes on listening. That is no fault, and it can hold nobody up.
#[test]
fn one_that_only_listens_holds_nobody_up() {
    let mut s = stuck(&["b"]);
    s.stuck.insert("c".into());
    let away: Vec<String> = vec!["c".into()];
    let goal = forward(&s);
    let mut all = s.look();
    all.remove("c");
    assert_eq!(reasons(&goal, &all, &away), Vec::<String>::new(), "c has no vote, so no majority is lost");
    let start = Start::of(&all, &away).unwrap();
    let b = |part| Next::Do(Step { machine: "b".into(), part });
    assert_eq!(next(&goal, &start, &all, None), b(Part::Services));
    s.release.get_mut("b").unwrap().0 = 2;
    let mut all = s.look();
    all.remove("c");
    all.get_mut("b").unwrap().as_mut().unwrap().machine.services.as_mut().unwrap().id = id_of(&goal);
    let a = Next::Do(Step { machine: "a".into(), part: Part::Services });
    assert_eq!(next(&goal, &start, &all, None), a, "nobody could take the lead over");
}
#[test]
fn whoever_had_the_store_is_never_taken_for_one_that_never_had_it() {
    // Both had it and are silent. The member that leads has started again, so it has not heard from them at all.
    let mut s = Sim::new(1);
    s.leads = "a".into();
    let goal = forward(&s);
    let silent = |all: &mut All, vote: bool| {
        for m in all.values_mut().flatten().filter_map(|s| s.core.as_mut()?.as_mut().ok()) {
            for m in m.members.iter_mut().filter(|m| m.name != "a") {
                (m.applied, m.votes) = (None, vote);
            }
        }
        for n in ["b", "c"] {
            all.get_mut(n).unwrap().as_mut().unwrap().core = Some(Err("away".into()));
        }
    };
    let mut all = s.look();
    silent(&mut all, true);
    let start = Start::of(&all, &[]).unwrap();
    assert!(
        matches!(next(&goal, &start, &all, None), Next::Wait(w) if w.contains("b: ") && w.contains("c: "))
    );
    assert!(!show_plan(&goal, &all).contains("NOT A MEMBER"));
    // They had a vote when the command began, and lost it since.
    let start = Start::of(&s.look(), &[]).unwrap();
    let mut all = s.look();
    silent(&mut all, false);
    assert!(matches!(next(&goal, &start, &all, None), Next::Wait(_)));
    // Two name different leaders, so nobody can tell who counts.
    let mut two = stuck(&["b"]).look();
    let start = Start::of(&two, &[]).unwrap();
    let c = two.get_mut("c").unwrap().as_mut().unwrap().core.as_mut().unwrap().as_mut().unwrap();
    c.members.iter_mut().for_each(|m| m.leads = m.name == "c");
    assert!(!matches!(next(&goal, &start, &two, None), Next::HandOver(_)));
    assert!(listeners(&start, &two).is_empty());
    // One that counts is ill as well: the others are not touched meanwhile.
    let mut s = stuck(&["b"]);
    s.broken.insert("c".into());
    let all = s.look();
    let start = Start::of(&all, &[]).unwrap();
    assert!(!matches!(next(&goal, &start, &all, None), Next::Do(Step { machine, .. }) if machine != "c"));
}
#[test]
fn back_goes_the_other_way_round() {
    let mut s = Sim::new(2);
    let done = s.run(&Goal::Back);
    let want =
        ["a agent", "c agent", "n agent", "b agent", "a services", "c services", "over b", "b services"];
    assert_eq!(done, want);
}
/// The member that leads has lost its vote, and waits for ever with another one like it. That is what the old
/// programs do. Each of them that ends gives the lead away, and then all get their votes.
#[test]
fn a_leader_without_a_vote_does_not_stop_the_upgrade() {
    let mut s = Sim::new(1);
    let goal = forward(&s);
    let id = id_of(&goal);
    let mut ill = true;
    let look = |s: &Sim, ill: bool| {
        let mut all = s.look();
        for x in all.values_mut().flatten() {
            let m = &mut x.machine;
            let new = [&mut m.services, &mut m.agent].into_iter().flatten().filter(|i| i.id == NEW);
            new.for_each(|i| i.id.clone_from(&id));
            let members = x.core.iter_mut().flatten().flat_map(|c| &mut c.members);
            members.for_each(|m| m.votes = !ill || m.name == "a");
        }
        all
    };
    let start = Start::of(&look(&s, ill), &[]).unwrap();
    let mut done = vec![];
    loop {
        match next(&goal, &start, &look(&s, ill), None) {
            Next::Done => break,
            Next::Wait(w) => panic!("{done:?}, and then it waits: {w}"),
            Next::HandOver(n) => {
                done.push(format!("over {n}"));
                (s.leads, ill) = (if n == "a" { "b" } else { "a" }.into(), false);
            }
            Next::Do(x) => {
                done.push(format!("{} {}", x.machine, x.part.name()));
                let r = s.release.get_mut(&x.machine).unwrap();
                match x.part {
                    Part::Secrets => unreachable!(),
                    Part::Services => {
                        r.0 = 2;
                        if s.leads == x.machine {
                            (s.leads, ill) = ("a".into(), false);
                        }
                    }
                    Part::Agent => r.1 = 2,
                }
            }
        }
        assert!(done.len() < 20, "{done:?}");
    }
    assert_eq!(done[..2], ["c services", "b services"], "{done:?}");
    assert!(!ill && s.release.iter().all(|(n, r)| r.1 == 2 && (r.0 == 2 || n == "n")), "{done:?}");
}
/// Whatever was done when a person turns round, everything old comes back, and then the way forward is open again.
#[test]
fn from_every_step_the_way_back_is_open() {
    for who in [&[][..], &["b"], &["b", "c"]] {
        for forgets in [false, true] {
            for steps in 0.. {
                let new = || Sim { forgets, ..if who.is_empty() { Sim::new(1) } else { stuck(who) } };
                let mut s = new();
                let first = s.look();
                let done = steps_forward(&mut s, &first, steps);
                let at = format!("{who:?}, {forgets}, after {done:?}");
                assert!(!done.iter().any(|d| d.starts_with("wait")), "{at}");
                let back = s.run(&Goal::Back);
                assert!(!back.iter().any(|d| d.starts_with("wait")), "{at}: {back:?}");
                assert!(s.release.values().all(|r| *r == (1, 1)), "{at}: {back:?}");
                let again = s.look();
                let more = goes_forward(&mut s, &again);
                assert!(!more.iter().any(|d| d.starts_with("wait")), "{at}, back, and then {more:?}");
                assert!(s.release.iter().all(|(n, r)| r.1 == 2 && (r.0 == 2 || n == "n")), "{at}: {more:?}");
                if done.len() < steps {
                    break;
                }
            }
        }
    }
}
#[test]
fn nothing_is_touched_while_something_else_is_ill() {
    let mut s = Sim::new(1);
    let goal = forward(&s);
    let start = Start::of(&s.look(), &[]).unwrap();
    // One is ill: only the work on this one goes on.
    s.broken.insert("c".into());
    assert_eq!(
        next(&goal, &start, &s.look(), None),
        Next::Do(Step { machine: "c".into(), part: Part::Services })
    );
    // The same for one that always looks well when somebody asks, and falls over in between.
    let again = |m: &str| Some((m.to_owned(), "kermanich-core".to_owned()));
    let other = Sim::new(1).look();
    let next_after = |m| next(&goal, &start, &other, again(m).as_ref());
    assert_eq!(next_after("a"), Next::Do(Step { machine: "a".into(), part: Part::Services }));
    assert!(matches!(next(&goal, &start, &s.look(), again("a").as_ref()), Next::Wait(_)));
    s.broken.insert("a".into());
    assert!(
        matches!(next(&goal, &start, &s.look(), None), Next::Wait(w) if w.contains("a: ") && w.contains("c: "))
    );
    // It has everything already, so there is nothing that could heal it.
    s.broken = ["n".to_owned()].into();
    let mut all = s.look();
    all.insert("n".into(), Err("no route".into()));
    assert!(matches!(next(&goal, &start, &all, None), Next::Wait(w) if w.contains("no route")));
    // A node that was ready and is not any more.
    let mut all = Sim::new(1).look();
    for c in all.values_mut().flatten().filter_map(|s| s.core.as_mut()?.as_mut().ok()) {
        c.nodes[1].state = "silent".into();
    }
    let b = Next::Do(Step { machine: "b".into(), part: Part::Services });
    assert_eq!(next(&goal, &start, &all, None), b, "the work on this machine may be what heals it");
    for c in all.values_mut().flatten().filter_map(|s| s.core.as_mut()?.as_mut().ok()) {
        c.nodes[1].state = "ready".into();
        c.settled = false;
    }
    assert!(matches!(next(&goal, &start, &all, None), Next::Wait(_)));
}
#[test]
fn what_must_not_begin() {
    let s = Sim::new(1);
    let to = forward(&s);
    let said = |goal: &Goal, all: &All, without: &[String]| reasons(goal, all, without).join("\n");
    assert_eq!(said(&to, &s.look(), &[]), "");
    assert_eq!(said(&to, &Sim::new(2).look(), &[]), "");
    assert!(said(&to, &Sim::new(3).look(), &[]).contains("newer"));
    // An older repair of the same release is a way back too.
    let mut later = s.look();
    let i = later.get_mut("a").unwrap().as_mut().unwrap().machine.services.as_mut().unwrap();
    (i.program.release, i.program.name) = (2, "0.2.9".into());
    assert!(said(&to, &later, &[]).contains("a: the services has release 0.2.9, which is newer"));
    assert!(said(&to, &Sim::new(0).look(), &[]).contains("Take every release between"));
    // After `finish` the way back is closed.
    assert!(said(&Goal::Back, &s.look(), &[]).is_empty());
    let mut done = Sim::new(2);
    assert!(said(&Goal::Back, &done.look(), &[]).contains("was finished"));
    done.format = 1;
    assert_eq!(said(&Goal::Back, &done.look(), &[]), "");
    // What `back` says when nothing from before is there any more.
    let ended = |way: [Option<Way>; 2]| {
        let mut all = Sim::new(1).look();
        for (n, w) in ["a", "n"].into_iter().zip(way) {
            all.get_mut(n).unwrap().as_mut().unwrap().machine.way = w;
        }
        assert!(left(&Goal::Back, &all).is_empty());
        nothing_from_before(&all)
    };
    assert!(ended([None, None]).unwrap_err().contains("Either there was no upgrade"));
    assert!(ended([Some(Way::Used), None]).unwrap().contains("already"));
    assert!(ended([Some(Way::Used), Some(Way::Finished)]).unwrap_err().contains("was finished"));
    let mut all = Sim::new(1).look();
    all.insert("b".into(), Err("no answer".into()));
    assert!(nothing_from_before(&all).unwrap_err().contains("b does not say"));
    // Over two releases at once there would be no way back.
    let mut next = Sim::new(2);
    next.format = 1;
    let three = Manifest { program: program(3), cpu: "aarch64".into(), sums: BTreeMap::new() };
    let three = Goal::Forward([("aarch64".to_owned(), three)].into());
    assert!(said(&three, &next.look(), &[]).contains("upgrade finish"));
    // With one of three away, no other one may restart.
    let mut all = s.look();
    all.remove("c");
    assert!(said(&to, &all, &["c".into()]).contains("majority"));
    // SSH led somewhere else.
    let mut all = s.look();
    all.get_mut("a").unwrap().as_mut().unwrap().machine.name = "b".into();
    assert!(said(&to, &all, &[]).contains("--at a="));
    // Silence is no permission.
    let mut all = s.look();
    all.values_mut().flatten().for_each(|s| s.core = s.core.as_ref().map(|_| Err("away".into())));
    assert!(said(&Goal::Back, &all, &[]).contains("nobody knows"));
}
/// It calls itself a good standby. Seen on machines: the upgrade had changed two members, and stopped at the third.
#[test]
fn a_member_whose_openbao_is_cut_off_is_named_before_anything_is_changed() {
    let mut s = Sim::new(1);
    let to = forward(&s);
    let said = |goal: &Goal, all: &All, without: &[String]| reasons(goal, all, without).join("\n");
    let start = Start::of(&s.look(), &[]).unwrap();
    s.cut.insert("c".into());
    let text = said(&to, &s.look(), &[]);
    assert!(
        text.starts_with("c: its OpenBao sees no member that leads") && text.contains("--without c"),
        "{text}"
    );
    assert!(text.contains("port 8201 of 192.0.2.1") && !text.contains("307"), "{text}");
    // Nobody leads at all: to leave one out does not help.
    let mut none = Sim::new(1);
    none.cut = ["a", "b", "c"].map(str::to_owned).into();
    let text = said(&to, &none.look(), &[]);
    assert!(text.starts_with("no member of OpenBao leads") && !text.contains("--without"), "{text}");
    // Left out by a person, and no machine without a core counts.
    let mut all = s.look();
    all.remove("c");
    assert!(!said(&to, &all, &["c".into()]).contains("OpenBao"));
    // It happens in the middle. Nothing goes on, not even on this machine, and the text says what it is.
    match next(&to, &start, &s.look(), None) {
        Next::Wait(w) => assert!(w.contains("c: its OpenBao sees no") && !w.contains("307"), "{w}"),
        x => panic!("{x:?}"),
    }
    // The way back brings no OpenBao, and must not depend on it.
    let mut s = Sim::new(2);
    (s.format, s.cut) = (1, ["c".to_owned()].into());
    assert_eq!(said(&Goal::Back, &s.look(), &[]), "");
    assert!(matches!(next(&Goal::Back, &start, &s.look(), None), Next::Do(x) if x.machine == "c"));
}
#[test]
fn finish_needs_everybody() {
    let mut s = Sim::new(2);
    s.format = 1;
    assert_eq!(unfinished(&s.look(), &[]), Vec::<String>::new());
    s.release.get_mut("n").unwrap().1 = 1;
    assert!(unfinished(&s.look(), &[]).join("\n").contains("n: the agent has release 0.1"));
    // A node that was left out still counts, as the core remembers it.
    let mut all = s.look();
    all.remove("n");
    let no = unfinished(&all, &["n".into()]).join("\n");
    assert!(no.contains("left out") && no.contains("said last"), "{no}");
}
#[test]
fn a_person_hears_of_the_new_root_before_they_agree() {
    let s = Sim::new(1);
    let plan = show_plan(&forward(&s), &s.look());
    let (a, b) = (plan.find("kermanich authority").unwrap(), plan.find("In this order").unwrap());
    assert!(a < b && plan.contains("each of a, b, c, n signs"), "{plan}");
    assert!(!show_plan(&Goal::Back, &s.look()).contains("authority"));
    assert_eq!(pages(&Sim::new(2).look()), "", "their agents know the common root");
}
/// The programs of the published state and of this one have the same release and the same name.
#[test]
fn finish_goes_by_the_format_and_not_by_the_release() {
    let s = Sim::new(2);
    let this = Program::this();
    let old = Program { format: this.format - 1, ..this.clone() };
    let mut all = s.look();
    all.get_mut("a").unwrap().as_mut().unwrap().machine.services.as_mut().unwrap().program = old.clone();
    let no = unfinished(&all, &[]).join("\n");
    assert!(no.starts_with("a: the services has") || no.contains("a: the "), "{no}");
    assert!(no.contains(&format!("reads formats up to {}", old.format)), "{no}");
    // A machine that only the core knows.
    let mut all = s.look();
    for c in all.values_mut().flatten().filter_map(|s| s.core.as_mut()?.as_mut().ok()) {
        c.nodes.iter_mut().find(|n| n.name == "n").unwrap().program = old.clone();
        c.behind =
            vec!["the agent of n reads formats up to 2".into(), "the engine postgres reads less".into()];
    }
    let no = unfinished(&all, &[]);
    assert_eq!(no.len(), 2, "each of them once: {no:?}");
    assert!(no[0].starts_with("n: its agent said last") && no[1].contains("engine postgres"), "{no:?}");
}
/// Two builds of one release: the number says nothing, and only the sums show who is behind.
#[test]
fn finish_sees_an_upgrade_between_two_builds_that_broke_off() {
    let s = Sim::new(2);
    let behind = |all: &mut All, n: &str, p: Part| {
        let m = &mut all.get_mut(n).unwrap().as_mut().unwrap().machine;
        let i = if p == Part::Agent { &mut m.agent } else { &mut m.services };
        let i = i.as_mut().unwrap();
        (i.id, i.before) = ("older".into(), None);
    };
    // One machine is behind.
    let mut all = s.look();
    behind(&mut all, "n", Part::Agent);
    let no = unfinished(&all, &[]);
    assert!(no.len() == 1 && no[0].starts_with("n: the agent has other programs"), "{no:?}");
    // It broke off after the first step, so most are behind. Those are named, and not the new one.
    let mut all = s.look();
    for n in ["a", "b", "c", "n"] {
        behind(&mut all, n, Part::Agent);
        if ["b", "c"].contains(&n) {
            behind(&mut all, n, Part::Services);
        }
    }
    let no = unfinished(&all, &[]);
    assert_eq!(no.len(), 6, "{no:?}");
    assert!(!no.iter().any(|t| t.starts_with("a: the services")), "{no:?}");
    // Another processor has other sums by nature.
    let mut all = s.look();
    behind(&mut all, "n", Part::Agent);
    all.get_mut("n").unwrap().as_mut().unwrap().machine.cpu = "x86_64".into();
    assert_eq!(unfinished(&all, &[]), Vec::<String>::new());
    // Nobody to compare with. What it was to get is written there.
    let m = &mut all.get_mut("n").unwrap().as_mut().unwrap().machine;
    m.awaits = Some(Awaits { name: "0.2".into(), id: "built-for-it".into(), without_backup: None });
    let no = unfinished(&all, &[]);
    assert!(no.len() == 1 && no[0].starts_with("n: the agent has not got 0.2 (built-for-it)"), "{no:?}");
    all.get_mut("n").unwrap().as_mut().unwrap().machine.agent.as_mut().unwrap().id = "built-for-it".into();
    assert_eq!(unfinished(&all, &[]), Vec::<String>::new());
    // Cut off between the files and the restart.
    let mut all = s.look();
    all.get_mut("c").unwrap().as_mut().unwrap().machine.units[0].stale = true;
    let no = unfinished(&all, &[]).join("\n");
    assert!(no.contains("c: kermanich-node still runs the program from before"), "{no}");
}

/// What an upgrade does about a backup before its first step.
#[test]
fn it_begins_with_a_good_backup_or_with_a_reason() {
    use super::super::care::{Care, hex, kept, no_backup, unhex};
    use kermanich_proto::Fault;
    use kermanich_setup::backup::Ready;
    let mut s = Sim::new(1);
    let to = forward(&s);
    let of = |all: &All, why: Option<&str>| Care::of(&to, all, why).unwrap();
    let mut all = s.look();
    assert_eq!(of(&all, None), Care::Backup);
    assert_eq!(of(&all, Some(" the bucket is gone ")), Care::Without("the bucket is gone".into()));
    assert!(Care::of(&to, &all, Some(" ")).is_err(), "a reason that says nothing");
    // Only when every member says that it is for tests.
    let tests = |all: &mut All, who: &[&str]| {
        for (n, s) in all.iter_mut() {
            s.as_mut().unwrap().machine.test = who.contains(&n.as_str());
        }
    };
    tests(&mut all, &["a", "b", "n"]);
    assert_eq!(of(&all, None), Care::Backup);
    tests(&mut all, &["a", "b", "c"]);
    assert_eq!(of(&all, None), Care::Tests);
    // One core of the new release runs, or one OpenBao. A backup of now would be none from before.
    s.release.get_mut("a").unwrap().0 = 2;
    let mut all = s.look();
    all.get_mut("a").unwrap().as_mut().unwrap().machine.services.as_mut().unwrap().id = id_of(&to);
    assert_eq!(of(&all, None), Care::Begun);
    let mut s = Sim::new(1);
    s.bao.insert("a".into(), false);
    assert_eq!(of(&s.look(), Some("x")), Care::Begun);

    let needed = Ok(Ready::Needed("the last backup is 90 minutes old".into()));
    assert!(Care::Backup.line(Some(&needed)).contains("a backup is made, because the last backup is 90"));
    assert!(Care::Begun.line(Some(&needed)).contains("no backup is made now"));
    let none = Fault::new("Setup", "no backup of this installation is set up").fix("kermanich backup setup");
    let line = Care::Backup.line(Some(&Err(none.clone())));
    assert!(line.starts_with("IT WOULD STOP") && line.contains("--without-backup"), "{line}");
    let f = no_backup(&none);
    assert!(f.text.contains("nothing was changed") && f.fix.contains("--without-backup"), "{f:?}");

    // The reason goes through a shell, and stays on the machines until the audit log has it.
    let why = "it's `a` \"drill\" für $HOME; rm -rf /";
    assert_eq!(unhex(&hex(why)).as_deref(), Some(why));
    assert!(hex(why).bytes().all(|b| b.is_ascii_alphanumeric()));
    assert!(unhex("").is_none() && unhex("2").is_none() && unhex("20").is_none() && unhex("zz").is_none());
    let mut all = Sim::new(1).look();
    assert_eq!(kept(&all), None);
    let is = Awaits { name: "0.2".into(), id: "x".into(), without_backup: Some(why.into()) };
    all.get_mut("n").unwrap().as_mut().unwrap().machine.awaits = Some(is);
    assert_eq!(kept(&all).as_deref(), Some(why));
}

/// Its core calls itself `local`, and a backup is made on the machine that leads.
#[test]
fn a_core_that_is_alone_leads_under_the_name_of_its_machine() {
    let mut s = Sim::new(1).look().remove("b").unwrap().unwrap();
    let m = &mut s.core.as_mut().unwrap().as_mut().unwrap().members;
    m.retain(|m| m.leads);
    (m[0].name, m[0].address) = ("local".into(), String::new());
    let alone = |s: Seen| leader(&All::from([("shop".to_owned(), Ok(s))]));
    assert_eq!(alone(s.clone()).as_deref(), Some("local"));
    assert_eq!(alone(super::super::site::by_machine("shop", s)).as_deref(), Some("shop"));
}
