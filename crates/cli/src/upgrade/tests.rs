use super::*;
use kermanich_setup::upgrade::UnitState;

const NEW: &str = "new";
fn program(release: u32) -> Program {
    Program { release, name: format!("0.{release}"), format: release }
}
/// Three members that are nodes, and one machine that only is a node. `b` leads.
struct Sim {
    release: BTreeMap<String, (u32, u32)>,
    bao: BTreeMap<String, bool>,
    leads: String,
    broken: BTreeSet<String>,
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
            format: release,
        }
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
                votes: true,
                applied: Some((1000, if self.broken.contains(*n) { 9000 } else { 100 })),
                program: None,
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
        let core = Core { members, nodes: nodes.collect(), settled: true, format: self.format };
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
                courier: None,
                free_mib: 9999,
                holders: BTreeMap::new(),
            };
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
                    self.leads = "a".into();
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

#[test]
fn cores_before_agents_and_the_leader_last() {
    let mut s = Sim::new(1);
    s.bao.values_mut().for_each(|b| *b = false);
    let goal = forward(&s);
    let id = id_of(&goal);
    // The same as `run`, with the real ID in the answers.
    let start = Start::of(&s.look(), &[]).unwrap();
    let mut done = vec![];
    loop {
        let mut all = s.look();
        for x in all.values_mut().flatten() {
            for i in [&mut x.machine.services, &mut x.machine.agent].into_iter().flatten() {
                if i.id == NEW {
                    i.id.clone_from(&id);
                }
            }
        }
        match next(&goal, &start, &all, None) {
            Next::Done => break,
            Next::HandOver(n) => {
                done.push(format!("over {n}"));
                s.leads = "a".into();
            }
            Next::Do(x) => {
                done.push(format!("{} {}", x.machine, x.part.name()));
                let r = s.release.get_mut(&x.machine).unwrap();
                match x.part {
                    Part::Secrets => *s.bao.get_mut(&x.machine).unwrap() = true,
                    Part::Services => r.0 = 2,
                    Part::Agent => r.1 = 2,
                }
            }
            Next::Wait(w) => panic!("{w}"),
        }
        assert!(done.len() < 30, "{done:?}");
    }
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
#[test]
fn back_goes_the_other_way_round() {
    let mut s = Sim::new(2);
    let done = s.run(&Goal::Back);
    let want =
        ["a agent", "c agent", "n agent", "b agent", "a services", "c services", "over b", "b services"];
    assert_eq!(done, want);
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
    assert!(said(&to, &Sim::new(0).look(), &[]).contains("Take every release between"));
    // After `finish` the way back is closed.
    assert!(said(&Goal::Back, &s.look(), &[]).is_empty());
    let mut done = Sim::new(2);
    assert!(said(&Goal::Back, &done.look(), &[]).contains("was finished"));
    done.format = 1;
    assert_eq!(said(&Goal::Back, &done.look(), &[]), "");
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
