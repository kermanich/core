//! The deletion gate. One function, asked before every outside call and before every commit that
//! removes an object or a volume.
//!
//! Only `gate` can make a `Pass`, and nothing is performed or removed without one, so a second
//! route to a delete does not compile.
use crate::mode::TestMode;
use kermanich_model::{Id, Loss, State};
use kermanich_proto::engine::Effect;
use serde::{Deserialize, Serialize};

/// A permit is good for this long.
pub const PERMIT_MS: u64 = 3_600_000;
pub const MAX_DELETES: u64 = 10;
pub const MAX_SHARE: u64 = 20;

/// What is about to happen.
#[derive(Clone, Copy, Debug)]
pub struct Declared<'a> {
    pub object: &'a Id,
    pub state: State,
    pub step: &'a str,
    pub effect: Effect,
    pub loss: &'a Loss,
    /// The plan this follows from. Empty when there is none: then the input was missing or unreadable.
    pub plan: &'a str,
    /// `--expect` was given, and the plan somebody saw did not contain this.
    pub surprise: bool,
    /// A part that is made again at once elsewhere, such as a disk that follows its program. It does not count
    /// as one of many deletes, because nothing of the target goes.
    pub moves: bool,
    /// Only for an instance of a machine group, read again right before the call.
    pub machine: Option<&'a MachineFacts>,
    /// Only for a disk that a pool of test environments made, read again right before the order.
    pub trial: Option<&'a TrialFacts>,
}
/// The owner's decision of 2026-12-21: a cloud machine may be deleted without a signature only if a machine
/// group created it, it has been drained, it holds no volume, and it is off the list of machines; never one
/// of a member of the core, and only while its group shrinks. `None` is "cannot tell", and that is no.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MachineFacts {
    pub made_by_group: Option<bool>,
    pub drained: Option<bool>,
    /// No local volume, none in the trash, no snapshot, and no disk attached in the cloud.
    pub holds_nothing: Option<bool>,
    pub off_the_list: Option<bool>,
    pub core_member: Option<bool>,
    /// The group is still wanted and has a smaller number: not a deleted group, and not an empty file.
    pub shrinks: Option<bool>,
}
impl MachineFacts {
    pub fn all_hold(&self) -> bool {
        let yes = |x: Option<bool>| x == Some(true);
        yes(self.made_by_group)
            && yes(self.drained)
            && yes(self.holds_nothing)
            && yes(self.off_the_list)
            && self.core_member == Some(false)
            && yes(self.shrinks)
    }
}
/// The owner's decision of 2026-12-22, for test installations only: the copies of an environment, the volumes that a
/// patch adds inside one, and its base may go without a signature. Everything else needs one there too. `None` is "cannot
/// tell", and that is no. `core/spec15-test-environments.md`, section 8.
#[derive(Clone, Debug, Default)]
pub struct TrialFacts {
    /// All four places say that this is a test installation.
    pub mode: Option<TestMode>,
    /// The store: a copy, a base or a volume of a patch, of an environment that is in this pool, by ID and number.
    pub made_by_pool: Option<bool>,
    /// The store: nobody keeps the environment.
    pub kept: Option<bool>,
    /// The store: it is an older number than the one in use, or the environment is leaving.
    pub used_up: Option<bool>,
    /// The machine: nobody has it open.
    pub closed: Option<bool>,
    /// The machine, from LVM: the mark names this installation, pool, environment and volume.
    pub marked: Option<bool>,
    /// The machine, from LVM: it was made from the base or the capture that the store names. For a volume of a patch: from
    /// nothing, and the store knows the patch.
    pub origin: Option<bool>,
}
impl TrialFacts {
    pub fn all_hold(&self) -> bool {
        let yes = |x: Option<bool>| x == Some(true);
        self.mode.is_some()
            && yes(self.made_by_pool)
            && self.kept == Some(false)
            && yes(self.used_up)
            && yes(self.closed)
            && yes(self.marked)
            && yes(self.origin)
    }
}
/// What a signature becomes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Permit {
    pub object: Id,
    pub step: String,
    pub plan: String,
    pub at: u64,
    /// Its step has happened, and it permits no second one.
    pub used: bool,
    /// What was signed.
    pub loses: Vec<String>,
    /// For an operation that somebody asked for, and not for a step of a plan.
    pub asked: bool,
}
/// Deletes ordered for one target within the last hour, and how many objects it had before them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DeleteCounts {
    pub deletes: u64,
    pub objects: u64,
}

/// Proof that the gate was asked.
#[derive(Debug, PartialEq, Eq)]
pub struct Pass(());
/// For the test that shows what happens without a gate.
#[cfg(test)]
pub fn no_gate() -> Pass {
    Pass(())
}

#[derive(Debug, PartialEq, Eq)]
pub enum Verdict {
    Go(Pass),
    NeedsPerson(String),
    Never(&'static str),
}

pub fn gate(call: &Declared, permits: &[Permit], recent: DeleteCounts, now: u64) -> Verdict {
    if call.state == State::Detached {
        return Verdict::Never("it is detached. Bring its folder back, or retire the target");
    }
    let deletes = call.effect == Effect::Delete;
    if (deletes || call.loss.is_loss()) && (call.plan.is_empty() || call.state == State::Gone) {
        return Verdict::Never("no readable plan orders this");
    }
    // The two exceptions to signatures for a loss. Nothing else about the call is waived.
    let free = deletes
        && (call.machine.is_some_and(MachineFacts::all_hold) || call.trial.is_some_and(TrialFacts::all_hold));
    // A permit from the future means that a clock jumped: it does not count.
    let mine = |p: &&Permit| {
        p.object == *call.object && p.plan == call.plan && p.at <= now && now - p.at < PERMIT_MS
    };
    if call.loss.is_loss() && !free && !permits.iter().filter(mine).any(|p| p.step == call.step && !p.used) {
        return Verdict::NeedsPerson(match call.loss {
            Loss::Named(what) => format!("this loses {what}"),
            _ => "this may lose data".into(),
        });
    }
    // Whoever permitted one step of this delete has seen it, so the number of deletes is no surprise.
    if deletes && !call.moves && !permits.iter().any(|p| mine(&p)) {
        if call.surprise {
            return Verdict::NeedsPerson("the plan that was expected did not contain this delete".into());
        }
        let DeleteCounts { deletes: n, objects } = recent;
        // A group shrinks one machine at a time and has its own brakes. A reset throws copies away each time.
        if !free && (n > MAX_DELETES || n * 100 > objects * MAX_SHARE) {
            return Verdict::NeedsPerson(format!(
                "{n} of {objects} objects of this target are to be deleted, those of the last hour and those that wait"
            ));
        }
    }
    Verdict::Go(Pass(()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every combination of all inputs against the table in the specification, written as a table.
    #[test]
    fn every_combination() {
        let (a, b) = (Id::from_parts(1, 1), Id::from_parts(1, 2));
        let now = 10 * PERMIT_MS;
        let permit = |o: &Id, step: &str, plan: &str, at| Permit {
            object: o.clone(),
            step: step.into(),
            plan: plan.into(),
            at,
            used: false,
            loses: vec![],
            asked: false,
        };
        let used = |p: Permit| Permit { used: true, ..p };
        // (permit, names this step, names only the plan and object)
        let permits = [
            (vec![], false, false),
            (vec![permit(&a, "drop", "p", now)], true, true),
            (vec![permit(&a, "drop", "p", now - PERMIT_MS + 1)], true, true),
            (vec![permit(&a, "drop", "p", now - PERMIT_MS)], false, false),
            (vec![permit(&a, "drop", "p", now + 1)], false, false),
            (vec![permit(&b, "drop", "p", now)], false, false),
            (vec![permit(&a, "other", "p", now)], false, true),
            (vec![permit(&a, "drop", "q", now)], false, false),
            (vec![used(permit(&a, "drop", "p", now))], false, true),
            (vec![permit(&b, "drop", "p", now), permit(&a, "drop", "p", now)], true, true),
        ];
        let counts =
            [(0, 0, false), (1, 5, false), (1, 4, true), (10, 50, false), (11, 1000, true), (1, 0, true)];
        let mut seen = 0;
        for state in [State::Wanted, State::Retiring, State::Detached, State::Gone] {
            for effect in [Effect::Create, Effect::Change, Effect::Delete, Effect::Run] {
                for loss in [Loss::Nothing, Loss::Data, Loss::Named("x".into())] {
                    for plan in ["", "p"] {
                        for surprise in [false, true] {
                            for (p, step_ok, plan_ok) in &permits {
                                for (deletes, objects, many) in counts {
                                    let d = Declared {
                                        object: &a,
                                        state,
                                        step: "drop",
                                        effect,
                                        loss: &loss,
                                        plan,
                                        surprise,
                                        moves: false,
                                        machine: None,
                                        trial: None,
                                    };
                                    let got = gate(&d, p, DeleteCounts { deletes, objects }, now);
                                    let del = effect == Effect::Delete;
                                    let risky = del || loss != Loss::Nothing;
                                    let want = match () {
                                        () if state == State::Detached => 'n',
                                        () if risky && (plan.is_empty() || state == State::Gone) => 'n',
                                        () if loss != Loss::Nothing && !step_ok => 'p',
                                        () if del && (many || surprise) && !plan_ok => 'p',
                                        () => 'g',
                                    };
                                    let got = match got {
                                        Verdict::Go(_) => 'g',
                                        Verdict::NeedsPerson(_) => 'p',
                                        Verdict::Never(_) => 'n',
                                    };
                                    assert_eq!(got, want, "{d:?} {p:?} {deletes}/{objects}");
                                    seen += 1;
                                }
                            }
                        }
                    }
                }
            }
        }
        assert_eq!(seen, 4 * 4 * 3 * 2 * 2 * 10 * 6);
    }

    #[test]
    fn undeclared_loss_needs_a_person() {
        let id = Id::from_parts(1, 1);
        let d = Declared {
            object: &id,
            state: State::Wanted,
            step: "s",
            effect: Effect::Change,
            loss: &Loss::default(),
            plan: "p",
            surprise: false,
            moves: false,
            machine: None,
            trial: None,
        };
        assert!(matches!(gate(&d, &[], DeleteCounts::default(), 0), Verdict::NeedsPerson(_)));
        // A move is no surprise and no mass delete, but whatever it loses is still signed.
        let many = DeleteCounts { deletes: 50, objects: 50 };
        let moves = Declared { effect: Effect::Delete, loss: &Loss::Nothing, moves: true, ..d };
        assert!(matches!(gate(&moves, &[], many, 0), Verdict::Go(_)));
        let named = Loss::Named("x".into());
        assert!(matches!(gate(&Declared { loss: &named, ..moves }, &[], many, 0), Verdict::NeedsPerson(_)));
        assert!(matches!(gate(&Declared { plan: "", ..moves }, &[], many, 0), Verdict::Never(_)));
    }

    /// The owner's decision of 2026-12-21: each of the conditions missing on its own, or unknown, means a
    /// signature. All of them waive the signature for the loss of the machine and the brake, nothing else.
    #[test]
    fn a_group_deletes_its_machine_only_when_all_hold() {
        let id = Id::from_parts(1, 1);
        let all = MachineFacts {
            made_by_group: Some(true),
            drained: Some(true),
            holds_nothing: Some(true),
            off_the_list: Some(true),
            core_member: Some(false),
            shrinks: Some(true),
        };
        let loss = Loss::Named("the machine".into());
        let d = |f: &MachineFacts| -> Verdict {
            let d = Declared {
                object: &id,
                state: State::Retiring,
                step: "delete",
                effect: Effect::Delete,
                loss: &loss,
                plan: "p",
                surprise: false,
                moves: false,
                machine: Some(f),
                trial: None,
            };
            gate(&d, &[], DeleteCounts { deletes: 50, objects: 50 }, 0)
        };
        assert!(matches!(d(&all), Verdict::Go(_)));
        let one_off: [fn(&mut MachineFacts, Option<bool>); 6] = [
            |f, x| f.made_by_group = x,
            |f, x| f.drained = x,
            |f, x| f.holds_nothing = x,
            |f, x| f.off_the_list = x,
            |f, x| f.core_member = x.map(|b| !b),
            |f, x| f.shrinks = x,
        ];
        for set in one_off {
            for x in [Some(false), None] {
                let mut f = all.clone();
                set(&mut f, x);
                assert!(matches!(d(&f), Verdict::NeedsPerson(_)), "{f:?}");
            }
        }
        // Not for anything but a delete, and never without a plan or as a surprise.
        let base = Declared {
            object: &id,
            state: State::Retiring,
            step: "delete",
            effect: Effect::Delete,
            loss: &loss,
            plan: "",
            surprise: false,
            moves: false,
            machine: Some(&all),
            trial: None,
        };
        assert!(matches!(gate(&base, &[], DeleteCounts::default(), 0), Verdict::Never(_)));
        let surprise = Declared { plan: "p", surprise: true, ..base };
        assert!(matches!(gate(&surprise, &[], DeleteCounts::default(), 0), Verdict::NeedsPerson(_)));
        let change = Declared { plan: "p", effect: Effect::Change, ..base };
        assert!(matches!(gate(&change, &[], DeleteCounts::default(), 0), Verdict::NeedsPerson(_)));
    }

    /// The owner's decision of 2026-12-22: each fact missing on its own, or unknown, means a signature. All of them
    /// waive the signature for the disk and the brake, nothing else.
    #[test]
    fn a_pool_deletes_its_disk_only_when_all_hold() {
        let id = Id::from_parts(1, 1);
        let all = TrialFacts {
            mode: Some(crate::mode::for_tests()),
            made_by_pool: Some(true),
            kept: Some(false),
            used_up: Some(true),
            closed: Some(true),
            marked: Some(true),
            origin: Some(true),
        };
        let loss = Loss::Named("copy 7 of Volume/uploads".into());
        fn base<'a>((id, loss): (&'a Id, &'a Loss), f: Option<&'a TrialFacts>) -> Declared<'a> {
            Declared {
                object: id,
                state: State::Retiring,
                step: "discard",
                effect: Effect::Delete,
                loss,
                plan: "p",
                surprise: false,
                moves: false,
                machine: None,
                trial: f,
            }
        }
        let what = (&id, &loss);
        let many = DeleteCounts { deletes: 50, objects: 50 };
        let person = |d: &Declared| matches!(gate(d, &[], many, 0), Verdict::NeedsPerson(_));
        assert!(matches!(gate(&base(what, Some(&all)), &[], many, 0), Verdict::Go(_)));
        assert!(person(&base(what, None)));
        assert!(person(&base(what, Some(&TrialFacts::default()))));
        assert!(person(&base(what, Some(&TrialFacts { mode: None, ..all.clone() }))));
        let one_off: [fn(&mut TrialFacts, Option<bool>); 6] = [
            |f, x| f.made_by_pool = x,
            |f, x| f.kept = x.map(|b| !b),
            |f, x| f.used_up = x,
            |f, x| f.closed = x,
            |f, x| f.marked = x,
            |f, x| f.origin = x,
        ];
        for set in one_off {
            for x in [Some(false), None] {
                let mut f = all.clone();
                set(&mut f, x);
                assert!(person(&base(what, Some(&f))), "{f:?}");
            }
        }
        let f = Some(&all);
        for d in
            [Declared { plan: "", ..base(what, f) }, Declared { state: State::Detached, ..base(what, f) }]
        {
            assert!(matches!(gate(&d, &[], many, 0), Verdict::Never(_)));
        }
        assert!(person(&Declared { surprise: true, ..base(what, f) }));
        assert!(person(&Declared { effect: Effect::Change, ..base(what, f) }));
    }

    /// Nothing outside the driver may perform a call, and only the store layer may remove objects.
    #[test]
    fn one_route_to_perform() {
        fn walk(d: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
            for e in std::fs::read_dir(d).unwrap().flatten() {
                let p = e.path();
                if p.is_dir() {
                    walk(&p, out)
                } else if p.extension().is_some_and(|x| x == "rs") {
                    out.push(p)
                }
            }
        }
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().to_owned();
        let mut files = vec![];
        walk(&root, &mut files);
        assert!(files.len() > 8);
        let (perform, remove) = ([".perform", "("].concat(), ["Write::", "Delete("].concat());
        let remote = ["Request::", "Perform("].concat();
        let mut calls = 0;
        for f in files {
            let name = f.strip_prefix(&root).unwrap().to_string_lossy().replace('\\', "/");
            // The store layer itself, tests and fakes are not part of the core's logic.
            if name.contains("/tests/") || name.starts_with("store/") {
                continue;
            }
            let text = std::fs::read_to_string(&f).unwrap();
            let count = |what: &str| text.matches(what).count();
            match name.as_str() {
                "control/src/driver.rs" => calls += count(&perform),
                _ => assert_eq!(count(&perform), 0, "{name} performs a call beside the driver"),
            }
            let direct = ["Engine::", "perform("].concat();
            assert!(name == "control/src/engines.rs" || count(&direct) == 0, "{name} goes around the pass");
            if name != "control/src/remote.rs" {
                assert_eq!(count(&remote), 0, "{name} sends Perform to an engine");
            }
            assert!(name == "control/src/db.rs" || count(&remove) == 0, "{name} removes objects");
        }
        assert_eq!(calls, 1);
    }
}
