//! The deletion gate. One function, asked before every outside call and before every commit that
//! removes an object or a volume.
//!
//! Only `gate` can make a `Pass`, and nothing is performed or removed without one, so a second
//! route to a delete does not compile.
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
    // A permit from the future means that a clock jumped: it does not count.
    let mine = |p: &&Permit| {
        p.object == *call.object && p.plan == call.plan && p.at <= now && now - p.at < PERMIT_MS
    };
    if call.loss.is_loss() && !permits.iter().filter(mine).any(|p| p.step == call.step && !p.used) {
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
        if n > MAX_DELETES || n * 100 > objects * MAX_SHARE {
            return Verdict::NeedsPerson(format!(
                "{n} of {objects} objects of this target are to be deleted within one hour"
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
