//! `spec15-test-environments.md`, section 3: four places, and each of them alone can say no.
use super::{Core, Machine, node::FakeNode, paused};
use crate::db::NodeRow;
use crate::mode::{Mode, look};
use kermanich_model::Value;
use kermanich_proto::mode::Says;

async fn asked(c: &Core) -> Mode {
    look(&c.api.c).await
}
/// The core with one machine that has said hello, whose notes may say something else.
async fn running(m: &Machine, notes: &Machine) -> Core {
    let mut c = m.run();
    let (n, mut tasks) = FakeNode::new(notes);
    let mut link = n.connect(c.links.clone());
    c.tasks.spawn(async move {
        tokio::join!(async { while tasks.join_next().await.is_some() {} }, async {
            while link.join_next().await.is_some() {}
        });
    });
    while c.db.view().rows::<NodeRow>("").is_empty() {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    c
}

#[test]
fn all_four_say_test() {
    paused(async {
        let m = Machine::for_tests(1).await;
        let c = running(&m, &m).await;
        assert!(asked(&c).await.is_test());
        assert_eq!(c.status().await.get("mode").and_then(Value::as_text), Some("test"));
    });
}
#[test]
fn a_production_installation_says_nothing_and_asks_nobody() {
    paused(async {
        let m = Machine::new(1);
        m.identity("01-02").await;
        *m.courier.mode.lock().unwrap() = None;
        let c = running(&m, &m).await;
        assert!(matches!(asked(&c).await, Mode::Production));
        let s = c.status().await;
        assert_eq!(s.get("mode"), Some(&Value::Null));
        assert!(!format!("{s:?}").contains("counts as production"));
        assert_eq!(asked(&c).await.needed().unwrap_err().code, "NotATestInstallation");
    });
}
/// Nothing remembers that a machine said something else: as soon as it says the right word again, all is as before.
#[test]
fn a_machine_that_was_mended_counts_again_at_once() {
    paused(async {
        let m = Machine::for_tests(9).await;
        let mut other = m.clone();
        other.says = Says::Production;
        let c = running(&m, &other).await;
        assert!(matches!(asked(&c).await, Mode::Unclear(_)));
        // The agent starts again with the right file. The core goes on.
        let (n, mut tasks) = FakeNode::new(&m);
        let mut link = n.connect(c.links.clone());
        let live = async {
            tokio::join!(async { while tasks.join_next().await.is_some() {} }, async {
                while link.join_next().await.is_some() {}
            });
        };
        let mended = async {
            for _ in 0..100 {
                if asked(&c).await.is_test() {
                    return true;
                }
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
            false
        };
        tokio::select! {
            () = live => panic!("the machine stopped"),
            ok = mended => assert!(ok, "{:?}", asked(&c).await),
        }
    });
}
/// Somebody changes one place, or one is lost. In each case nothing for tests works, and `status` says who differs.
#[test]
fn each_place_alone_can_say_no() {
    paused(async {
        for (n, who) in
            ["the store", "installation.yaml", "OpenBao", "OpenBao", "the machine"].into_iter().enumerate()
        {
            let mut m = Machine::for_tests(n as u64).await;
            match n {
                0 => m.identity("01-02").await,
                2 => *m.courier.mode.lock().unwrap() = Some(Says::Production),
                3 => *m.courier.mode.lock().unwrap() = None,
                _ => {}
            }
            // The core and the machine have different files.
            let mut other = m.clone();
            match n {
                1 => m.says = Says::Production,
                4 => other.says = Says::Production,
                _ => {}
            }
            let c = running(&m, &other).await;
            let mode = asked(&c).await;
            let Mode::Unclear(why) = mode else { panic!("{who}: {mode:?}") };
            assert!(why.contains(who), "{who}: {why}");
            let s = c.status().await;
            assert_eq!(s.get("mode"), Some(&Value::Null), "{who}");
            assert!(format!("{s:?}").contains("counts as production"), "{who}: {s:?}");
        }
    });
}
/// The identity is made once, from the file of the first start.
#[test]
fn a_new_store_takes_the_mode_of_the_file_and_keeps_it() {
    paused(async {
        for (first, then) in [(Says::Test, Says::Production), (Says::Production, Says::Test)] {
            let mut m = Machine { store: Default::default(), says: first.clone(), ..Machine::new(3) };
            m.run().db.upgrade().await.unwrap();
            m.says = then;
            let c = m.run();
            c.db.upgrade().await.unwrap();
            assert_eq!(Says::of_identity(c.db.view().identity().as_deref()), first);
        }
    });
}
