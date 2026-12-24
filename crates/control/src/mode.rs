//! Whether this is an installation for tests (`core/spec15-test-environments.md`, section 3).
//!
//! Patches, captures and environments exist only there. The word stands in four places: the identity in the store, the
//! file on this machine, OpenBao, and what each machine says of itself. All four have to say "test". Whatever is missing,
//! cannot be read or differs counts as production, so whoever changes one of them has won nothing.
use crate::{
    builtin::Context,
    db::{NodeRow, View},
};
use kermanich_proto::{
    Fault,
    mode::Says,
    secrets::{Reply, Request},
};

/// Proof that all places were asked. Only `look` makes one, and every function that must never run in production
/// takes one, as deletes take a `Pass`.
#[derive(Clone, Debug)]
pub struct TestMode(());

#[derive(Clone, Debug)]
pub enum Mode {
    Test(TestMode),
    Production,
    /// Counts as production. The text says who says what.
    Unclear(String),
}
impl Mode {
    pub fn is_test(&self) -> bool {
        matches!(self, Mode::Test(_))
    }
    /// For a command that exists only in test installations.
    pub fn needed(self) -> Result<TestMode, Fault> {
        let no = |t: String, fix: &str| Err(Fault::new("NotATestInstallation", t).fix(fix));
        match self {
            Mode::Test(t) => Ok(t),
            Mode::Production => no(
                "this is a production installation, and this command exists only in one for tests".into(),
                "set up one of its own: `kermanich setup --test`. The mode of an installation never changes. A \
                 `kermanich dev` from before there was a mode: `kermanich dev reset --all`",
            ),
            Mode::Unclear(why) => no(
                format!(
                    "it is not clear that this is a test installation, so it counts as production: {why}"
                ),
                "find out who has changed it. `kermanich setup` changes no mode",
            ),
        }
    }
}

pub async fn look(c: &Context) -> Mode {
    let v = c.db.view();
    let mut all = vec![
        ("the store".to_owned(), Says::of_identity(v.identity().as_deref())),
        ("installation.yaml of the core".into(), c.db.mode.clone()),
    ];
    all.extend(machines(&v));
    // Production does not ask OpenBao for each status.
    if all.iter().any(|a| a.1.is_test()) {
        let secrets = match c.courier.ask(Request::Mode).await {
            Ok(Reply::Mode(s)) => s,
            Ok(_) => Says::Unclear("it gave another answer".into()),
            Err(f) => Says::Unclear(f.text),
        };
        all.push(("OpenBao".into(), secrets));
    }
    judge(all)
}
fn machines(v: &View) -> Vec<(String, Says)> {
    let says = |n: NodeRow| (format!("the machine {}", n.hello.name), Says::of_word(&n.hello.mode));
    v.rows::<NodeRow>("").into_iter().map(says).collect()
}
fn judge(all: Vec<(String, Says)>) -> Mode {
    if all.iter().all(|a| a.1.is_test()) && all.len() >= 3 {
        return Mode::Test(TestMode(()));
    }
    let odd = |a: &(String, Says)| !matches!(a.1, Says::Production);
    // A store that is just being made has no identity for a moment.
    if !all.iter().any(|a| a.1.is_test()) {
        return Mode::Production;
    }
    let word = |(who, s): (String, Says)| match s {
        Says::Test => format!("{who} says test"),
        Says::Production => format!("{who} says production"),
        Says::Unclear(why) => format!("{who} says nothing clear ({why})"),
    };
    debug_assert!(all.iter().any(odd));
    Mode::Unclear(all.into_iter().map(word).collect::<Vec<_>>().join(", "))
}

/// For tests of functions that take one.
#[cfg(test)]
pub fn for_tests() -> TestMode {
    TestMode(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(says: [Says; 4]) -> Vec<(String, Says)> {
        ["store", "file", "machine", "OpenBao"].into_iter().map(String::from).zip(says).collect()
    }
    #[test]
    fn one_place_that_does_not_agree_is_enough_for_production() {
        let test = || [Says::Test, Says::Test, Says::Test, Says::Test];
        assert!(judge(all(test())).is_test());
        for i in 0..4 {
            for other in [Says::Production, Says::Unclear("damaged".into())] {
                let mut one = test();
                one[i] = other.clone();
                let Mode::Unclear(why) = judge(all(one)) else { panic!("{i} {other:?}") };
                assert!(why.contains(&all(test())[i].0), "{why}");
                // And one place alone that says test wins nothing.
                let mut alone = [other.clone(), other.clone(), other.clone(), other];
                alone[i] = Says::Test;
                let f = judge(all(alone)).needed().unwrap_err();
                assert_eq!(f.code, "NotATestInstallation");
            }
        }
        assert!(matches!(judge(all(std::array::from_fn(|_| Says::Production))), Mode::Production));
        // Nobody was asked.
        assert!(!judge(vec![]).is_test());
    }
}
