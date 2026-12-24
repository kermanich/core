//! Whoever patches and then tests meets the new program, and never the old one.
use super::{
    cluster::{World4, program},
    node::FakeNode,
    *,
};
use crate::{db::RolloutRow, world::sleep_ms};
use kermanich_proto::change::RolloutOrder;
use kermanich_proto::env::{EnvReply, EnvRequest, NotYet, PatchOf};

const WORDS: &str = "---\nkind: Config\nname: words\nspec: {values: {a: one}}\n";
fn web() -> String {
    let about =
        "  copies: 2\n  uses: [{ref: Config/words, as: W_}]\n  rollout: {firstCopyFor: 5s, watch: 10s}\n";
    WORDS.to_owned() + &program("Service", "web", "web", about)
}
fn rollout(w: &World4) -> Option<RolloutRow> {
    w.core().db.view().row(w.object("Service/web").id.as_str())
}
async fn ask(w: &World4, q: EnvRequest) -> Reply {
    ask_any(w, Request::Env(q)).await
}
async fn ask_any(w: &World4, q: Request) -> Reply {
    let (tx, _rx) = mpsc::channel(16);
    w.core().api.answer("ann", q, &tx).await.unwrap()
}
async fn patch(w: &World4, label: &str, path: &str, to: Value) {
    let set = vec![(path.split('.').map(String::from).collect(), to)];
    let what = PatchOf::Fields { namespace: "/x".into(), label: label.into(), set };
    ask(w, EnvRequest::Patch { what, for_ms: 0, plan: false }).await;
}
async fn left(w: &World4, label: &str) -> Vec<NotYet> {
    let q = EnvRequest::Serves { target: "targets/dev".into(), objects: vec![label.into()] };
    match ask(w, q).await {
        Reply::Env(EnvReply::Serves(l)) => l,
        r => panic!("{r:?}"),
    }
}
async fn all_serve(w: &World4) {
    for _ in 0..400 {
        if left(w, "Service/web").await.is_empty() {
            return;
        }
        sleep_ms(250).await;
    }
    panic!("{:?}", left(w, "Service/web").await);
}
/// The versions to which any machine sends requests, with how many copies.
fn met(w: &World4) -> BTreeMap<String, usize> {
    let mut out = BTreeMap::new();
    let one = |n: &FakeNode| {
        n.see(|s| {
            let all =
                s.services.iter().flat_map(|s| &s.services).flat_map(|s| &s.ports).flat_map(|p| &p.targets);
            all.map(|t| t.version.clone()).collect::<Vec<_>>()
        })
    };
    w.nodes.iter().flat_map(|n| one(&n.0)).for_each(|v| *out.entry(v).or_insert(0) += 1);
    out
}
/// Asks as the command does. Afterwards every machine knows only one version, and not the one of before.
async fn only_the_new(w: &World4, label: &str, before: &BTreeMap<String, usize>) {
    // What a careless command would take for the end: the program is ready, and the new version answers somewhere.
    let mut too_early = 0;
    for _ in 0..400 {
        if left(w, label).await.is_empty() {
            let now = met(w);
            assert_eq!(now.len(), 1, "{now:?}");
            assert!(!before.contains_key(now.keys().next().unwrap()), "the old one: {now:?}");
            assert!(too_early > 0, "this test proves nothing");
            return;
        }
        too_early += usize::from(w.object("Service/web").is_ready() || met(w).len() > 1);
        sleep_ms(250).await;
    }
    panic!("{:?}", left(w, label).await);
}

#[test]
fn a_patch_has_ended_when_nobody_meets_the_old_program() {
    paused(async {
        for seed in 1..6 {
            let w = World4::of(Machine::for_tests(seed).await, 3).await;
            // One machine hears of a change as soon as the others, and sends requests to old copies for a while longer.
            w.nodes[2].0.state.lock().unwrap().late = 4_000;
            w.apply(&web()).await;
            w.ready(200, "Service/web").await;
            w.until(100, "requests", || !met(&w).is_empty()).await;
            all_serve(&w).await;
            for (label, path) in [("Service/web", "env.TEXT"), ("Config/words", "values.a")] {
                let before = met(&w);
                patch(&w, label, path, "other".into()).await;
                assert!(!left(&w, label).await.is_empty(), "it cannot be there at once");
                only_the_new(&w, label, &before).await;
            }
        }
    });
}
#[test]
fn a_number_of_copies_serves_as_well() {
    paused(async {
        let w = World4::of(Machine::for_tests(7).await, 3).await;
        w.apply(&web()).await;
        w.ready(200, "Service/web").await;
        for n in [4, 1] {
            patch(&w, "Service/web", "copies", Value::Int(n)).await;
            assert!(!left(&w, "Service/web").await.is_empty());
            all_serve(&w).await;
            assert!(met(&w).values().all(|c| *c == 3 * n as usize), "{:?}", met(&w));
        }
    });
}
/// What does not work does not keep anybody waiting for ten minutes, and says why.
#[test]
fn a_version_that_went_back_is_said_to_have_ended() {
    paused(async {
        let w = World4::of(Machine::for_tests(8).await, 3).await;
        w.apply(&web()).await;
        w.ready(200, "Service/web").await;
        patch(&w, "Service/web", "args", Value::List(vec!["broken".into()])).await;
        for _ in 0..4_000 {
            if let Some(n) = left(&w, "Service/web").await.first().filter(|n| n.ended) {
                assert_eq!((n.object.as_str(), n.namespace.as_str()), ("Service/web", "/x"));
                assert!(n.why.contains("went back"), "{}", n.why);
                return;
            }
            sleep_ms(1_000).await;
        }
        panic!("{:?}", left(&w, "Service/web").await);
    });
}
/// The second commit within the time of the watch waits, and that is what a person reads. With either order it comes. A
/// patch would not wait: `tests/patch.rs`.
#[test]
fn a_change_that_waits_for_the_watch_says_so() {
    paused(async {
        for order in [RolloutOrder::Skip, RolloutOrder::Back] {
            let w = World4::of(Machine::for_tests(9).await, 3).await;
            let text = |t: &str| {
                web().replace("watch: 10s", "watch: 20m").replace("{a: one}", &format!("{{a: {t}}}"))
            };
            w.apply(&text("none")).await;
            w.ready(200, "Service/web").await;
            w.until(3_000, "the first one is stable", || rollout(&w).is_some_and(|r| r.run.is_none())).await;
            w.apply(&text("one")).await;
            all_serve(&w).await;
            let status = async || match ask_any(&w, Request::Status).await {
                Reply::Status(v) => v.get("later").and_then(Value::as_list).unwrap().to_vec(),
                r => panic!("{r:?}"),
            };
            assert!(status().await.is_empty(), "nothing waits yet");
            w.apply(&text("two")).await;
            sleep_ms(60_000).await;
            let l = left(&w, "Service/web").await;
            assert!(!l[0].ended && l[0].why.contains("20 min in all"), "{l:?}");
            let both = |t: &str| {
                t.contains("kermanich rollout skip Service/web")
                    && t.contains("kermanich rollout back Service/web")
            };
            assert!(both(&l[0].why), "{l:?}");
            let s = status().await;
            let said = |k: &str| s[0].get(k).and_then(Value::as_text).unwrap().to_owned();
            assert_eq!((s.len(), said("object"), said("namespace")), (1, "Service/web".into(), "/x".into()));
            assert!(said("text").contains("waits for that") && both(&said("fix")), "{s:?}");
            let before = met(&w);
            let (namespace, label, reason) = ("/x".into(), "Service/web".into(), "seen".into());
            ask_any(&w, Request::Rollout { namespace, label, order, reason }).await;
            all_serve(&w).await;
            assert!(met(&w).keys().all(|v| !before.contains_key(v)), "{order:?}");
            assert!(status().await.is_empty());
        }
    });
}
