//! `spec15-test-environments.md`, section 4.
use super::*;
use crate::{
    db::{DetachedRow, SourceRow},
    patch::PatchRow,
    people::GrantRow,
    sources::Found,
    world::sleep_ms,
};
use kermanich_model::State;
use kermanich_proto::{
    client::Plan,
    cluster::Role,
    env::{EnvReply, EnvRequest, PatchOf, Patched, What},
};

const HOUR: u64 = 3_600_000;
const IMAGE: &str =
    "example.com/shop@sha256:5b0da975d434fb4475a57a353c505122dffbe8b066b7414a3a4391e20bc41028";

fn head(more: &str) -> String {
    format!("target: {TARGET}\ninstallation: e2e\nnamespace: /shop\n{more}")
}
fn tree(copies: u32, extra: &[(&str, &str)]) -> Tree {
    let shop = format!(
        "kind: Service\nname: shop\nspec:\n  copies: {copies}\n  uses: [{{ref: Config/words, as: W_}}]\n  pod: {{containers: {{main: {{image: '{IMAGE}'}}}}}}\n"
    );
    let mut t = Tree::from([
        ("t/target.yaml".into(), head("").into()),
        ("t/shop.yaml".into(), shop.into()),
        ("t/words.yaml".into(), "kind: Config\nname: words\nspec: {values: {a: one, b: two}}\n".into()),
    ]);
    t.extend(extra.iter().map(|(p, c)| (format!("t/{p}"), c.as_bytes().to_vec())));
    t
}
const DISK: (&str, &str) = ("disk.yaml", "kind: Volume\nname: disk\nspec: {size: 1Gi}\n");

struct Lab {
    m: Machine,
    c: Core,
}
impl Lab {
    /// Applied from a repository, unless `local`.
    async fn new(files: &Tree, local: bool) -> Lab {
        let m = Machine::for_tests(5).await;
        let c = m.run();
        let l = Lab { m, c };
        if local {
            l.c.apply(files, "t").await.unwrap();
        } else {
            l.commit(files, "c1").await;
            assert_eq!(l.state().await, "Applied", "{:?}", l.c.status().await.get("sources"));
        }
        l
    }
    async fn commit(&self, files: &Tree, commit: &str) {
        self.found(Found::Loaded(Box::new(load(files, "t").unwrap())), commit).await;
    }
    async fn found(&self, found: Found, commit: &str) {
        let repository = "https://example.com/r".into();
        let look = Look { repository, folder: "t".into(), seen: commit.into(), found };
        self.m.sources.0.lock().unwrap().push(look);
        self.c.api.syncer.look().await;
    }
    async fn state(&self) -> String {
        let s = self.c.status().await;
        s.get("sources.0.state").and_then(Value::as_text).unwrap_or_default().to_owned()
    }
    async fn ask(&self, who: &str, q: EnvRequest) -> Result<Reply, Fault> {
        let (tx, _rx) = mpsc::channel(16);
        self.c.api.answer(who, Request::Env(q), &tx).await
    }
    async fn plan(&self, who: &str, q: EnvRequest) -> Result<Plan, Fault> {
        match self.ask(who, q).await? {
            Reply::Plan(p) => Ok(p),
            r => panic!("{r:?}"),
        }
    }
    async fn set(&self, who: &str, label: &str, path: &str, to: Value) -> Result<Plan, Fault> {
        self.plan(who, set(label, path, to, false)).await
    }
    async fn files(&self, files: &Tree) -> Result<Plan, Fault> {
        let files = files.clone().into_iter().collect();
        let what = PatchOf::Files { files, target: "t".into() };
        self.plan("ann", EnvRequest::Patch { what, for_ms: 0, plan: false }).await
    }
    async fn drop(&self, who: &str, number: Option<u32>) -> Result<Reply, Fault> {
        self.ask(who, EnvRequest::DropPatch { namespace: "/shop".into(), number, plan: false }).await
    }
    async fn list(&self) -> Vec<Patched> {
        match self.ask("ann", EnvRequest::Patches { namespace: None }).await.unwrap() {
            Reply::Env(EnvReply::Patches(l)) => l,
            r => panic!("{r:?}"),
        }
    }
    fn object(&self, label: &str) -> Option<kermanich_model::Object> {
        self.c.api.find(&self.c.db.view(), "/shop", label).ok()
    }
    /// Its delete was ordered and needs a permit. Until then it goes on.
    fn waits(&self, label: &str) -> bool {
        let o = self.object(label).unwrap();
        assert_eq!(o.state, State::Wanted);
        self.c.db.view().work(&o.id).waits.is_some()
    }
    fn spec(&self, label: &str, path: &str) -> Value {
        self.object(label).unwrap().spec.get(path).cloned().unwrap_or_default()
    }
    fn row(&self) -> SourceRow {
        self.c.db.view().row(TARGET).unwrap()
    }
    /// Everything that the files decide about.
    fn all(&self) -> Vec<(String, Value, State, kermanich_model::object::Origin)> {
        let own = self.c.db.view().of_target(&target_id()).into_iter().filter(|o| o.owner.is_none());
        let mut all: Vec<_> = own.map(|o| (o.label(), o.spec, o.state, o.origin)).collect();
        all.sort_by(|a, b| a.0.cmp(&b.0));
        all
    }
    async fn damage(&self, f: impl FnOnce(PatchRow) -> Option<PatchRow>) {
        let mut tx = self.c.db.tx("test");
        let row = self.c.db.view().row::<PatchRow>(TARGET).unwrap();
        match f(row.clone()) {
            Some(r) => tx.put(r),
            None => tx.drop_row(row),
        }
        self.c.db.commit(tx).await.unwrap();
    }
}
fn set(label: &str, path: &str, to: Value, plan: bool) -> EnvRequest {
    let set = vec![(path.split('.').map(String::from).collect(), to)];
    let what = PatchOf::Fields { namespace: "/shop".into(), label: label.into(), set };
    EnvRequest::Patch { what, for_ms: 0, plan }
}

#[test]
fn a_patch_changes_what_runs_and_its_end_puts_it_back() {
    paused(async {
        for local in [false, true] {
            let l = Lab::new(&tree(1, &[]), local).await;
            let before = l.all();
            let p = l.plan("ann", set("Service/shop", "copies", Value::Int(3), true)).await.unwrap();
            assert_eq!(p.lines.len(), 1, "{:?}", p.lines);
            assert_eq!(p.lines[0].why, "patch 1 of ann");
            assert_eq!((l.all(), l.list().await.len()), (before.clone(), 0), "a plan changes nothing");

            l.set("ann", "Service/shop", "copies", Value::Int(3)).await.unwrap();
            l.set("ann", "Config/words", "values.a", "three".into()).await.unwrap();
            assert_eq!(l.spec("Service/shop", "copies"), Value::Int(3));
            assert_eq!(l.object("Service/shop").unwrap().origin.by, "ann");
            assert_eq!(l.row().patches, [1, 2]);
            let s = l.c.status().await;
            assert_eq!(s.get("patched.0.by"), Some(&"ann".into()));
            assert_eq!(s.get("patched.0.changes"), Some(&Value::Int(2)));
            let q = Request::Why { namespace: "/shop".into(), label: "Service/shop".into() };
            let Reply::Why(w) = l.c.ask(q).await.unwrap() else { panic!() };
            assert!(w[0].cause.contains("a patch of ann"), "{w:?}");
            let shown = l.list().await.remove(0).patches.remove(0).changes.remove(0);
            assert_eq!((shown.what, shown.before, shown.after), (What::Set, Value::Int(1), Value::Int(3)));

            l.drop("ann", Some(1)).await.unwrap();
            assert_eq!(l.spec("Service/shop", "copies"), Value::Int(1));
            assert_eq!(l.spec("Config/words", "values.a"), "three".into());
            l.drop("ann", None).await.unwrap();
            assert_eq!(l.all(), before, "with the place in the files, and nobody's name");
            assert!(l.list().await.is_empty());
            let past = l.c.db.view().history(&l.object("Service/shop").unwrap().id, 50);
            assert!(past.iter().any(|e| e.what == "patch ended" && e.who == "ann"), "{past:?}");
        }
    });
}
#[test]
fn the_later_number_counts_and_the_earlier_comes_back() {
    paused(async {
        let l = Lab::new(&tree(1, &[]), false).await;
        l.set("ann", "Service/shop", "copies", Value::Int(3)).await.unwrap();
        l.set("ann", "Service/shop", "copies", Value::Int(4)).await.unwrap();
        let covered: Vec<bool> = l.list().await[0].patches.iter().map(|p| p.changes[0].covered).collect();
        assert_eq!(covered, [true, false]);
        l.drop("ann", Some(2)).await.unwrap();
        assert_eq!(l.spec("Service/shop", "copies"), Value::Int(3));
        // A number is never used twice.
        l.set("ann", "Service/shop", "copies", Value::Int(5)).await.unwrap();
        assert_eq!(l.row().patches, [1, 3]);
    });
}
#[test]
fn files_that_differ_become_a_patch_and_saving_again_replaces_it() {
    paused(async {
        let l = Lab::new(&tree(1, &[]), false).await;
        let before = l.all();
        l.set("ann", "Config/words", "values.b", "mine".into()).await.unwrap();
        l.files(&tree(2, &[DISK])).await.unwrap();
        assert!(l.object("Volume/disk").is_some());
        assert_eq!(l.spec("Service/shop", "copies"), Value::Int(2));
        assert_eq!(l.spec("Config/words", "values.b"), "mine".into(), "the first patch still lies there");
        // Once more: without the disk, and with one copy again.
        let words = ("words.yaml", "kind: Config\nname: words\nspec: {values: {a: other, b: two}}\n");
        l.files(&tree(1, &[words])).await.unwrap();
        assert_eq!(l.spec("Service/shop", "copies"), Value::Int(1));
        assert_eq!(l.spec("Config/words", "values.a"), "other".into());
        assert_eq!(l.row().patches, [1, 3]);
        assert!(l.waits("Volume/disk"));
        // Back to what is in Git: nothing is left of it.
        l.files(&tree(1, &[])).await.unwrap();
        assert_eq!(l.row().patches, [1]);
        l.drop("ann", None).await.unwrap();
        let now: Vec<_> = l.all().into_iter().filter(|o| o.0 != "Volume/disk").collect();
        assert_eq!(now, before);
    });
}
/// Decision 1 of the owner is open. Until then the disk that a patch made waits for a signature like any other.
#[test]
fn no_patch_gets_around_the_gate() {
    paused(async {
        let l = Lab::new(&tree(1, &[DISK]), false).await;
        let p = l.files(&tree(1, &[])).await.unwrap();
        assert_eq!(p.waits_for.len(), 1, "{p:?}");
        sleep_ms(60_000).await;
        assert!(l.waits("Volume/disk"));
        // The end of the patch takes the order back.
        l.drop("ann", None).await.unwrap();
        assert!(!l.waits("Volume/disk"));
        let more = ("more.yaml", "kind: Volume\nname: more\nspec: {size: 1Gi}\n");
        l.files(&tree(1, &[DISK, more])).await.unwrap();
        let Reply::Plan(p) = l.drop("ann", None).await.unwrap() else { panic!() };
        assert_eq!(p.waits_for.len(), 1, "{p:?}");
    });
}
#[test]
fn a_commit_waits_until_the_patch_is_over() {
    paused(async {
        let l = Lab::new(&tree(1, &[]), false).await;
        l.set("ann", "Config/words", "values.a", "x".into()).await.unwrap();
        l.commit(&tree(2, &[]), "c2").await;
        assert_eq!(l.state().await, "Patched");
        l.found(Found::Removed, "c3").await;
        assert_eq!(l.state().await, "Patched");
        assert!(l.c.db.view().rows::<DetachedRow>("").is_empty());
        assert_eq!((l.spec("Service/shop", "copies"), l.row().commit.as_str()), (Value::Int(1), "c1"));
        // Neither by hand.
        let e = l.c.apply(&tree(2, &[]), "t").await.unwrap_err();
        assert_eq!(Fault::from(e).code, "Patched");
        sleep_ms(2 * HOUR + 10_000).await;
        assert_eq!((l.spec("Config/words", "values.a"), l.row().patches.len()), ("one".into(), 0));
        l.commit(&tree(2, &[]), "c2").await;
        assert_eq!((l.state().await.as_str(), l.spec("Service/shop", "copies")), ("Applied", Value::Int(2)));
    });
}
#[test]
fn a_target_has_one_owner_at_a_time() {
    paused(async {
        let l = Lab::new(&tree(1, &[]), false).await;
        let mut tx = l.c.db.tx("root");
        for (person, role) in [
            ("ann", Role::Developer),
            ("bob", Role::Developer),
            ("eve", Role::Viewer),
            ("ops", Role::Operator),
        ] {
            let namespace = "/shop".into();
            tx.put(GrantRow { rev: 0, person: person.into(), namespace, role, by: "root".into(), since: 0 });
        }
        l.c.db.commit(tx).await.unwrap();
        let code = |r: Result<Plan, Fault>| r.unwrap_err().code;
        assert_eq!(code(l.set("eve", "Service/shop", "copies", Value::Int(3)).await), "NotAllowed");
        l.set("ann", "Service/shop", "copies", Value::Int(3)).await.unwrap();
        assert_eq!(code(l.set("bob", "Service/shop", "copies", Value::Int(4)).await), "PatchedByOther");
        assert_eq!(l.drop("bob", None).await.unwrap_err().code, "NotAllowed");
        assert_eq!(l.drop("eve", None).await.unwrap_err().code, "NotAllowed");
        assert_eq!(l.row().patches, [1]);
        l.drop("ops", None).await.unwrap();
        l.set("bob", "Service/shop", "copies", Value::Int(4)).await.unwrap();
    });
}
#[test]
fn what_no_patch_may_change() {
    paused(async {
        let l = Lab::new(&tree(1, &[]), false).await;
        let before = l.all();
        let node = format!(
            "kind: NodeService\nname: n\nspec: {{pod: {{containers: {{main: {{image: '{IMAGE}'}}}}}}}}\n"
        );
        let moved = head("").replace("/shop", "/other");
        for (name, text) in
            [("n.yaml", node), ("target.yaml", moved), ("target.yaml", head("retire: true\n"))]
        {
            let f = l.files(&tree(1, &[(name, &text)])).await.unwrap_err();
            assert_eq!(f.code, "NotPatchable", "{f:?}");
        }
        for (label, path, to) in [
            ("Service/shop", "copis", Value::Int(3)),
            ("Service/shop", "copies", "many".into()),
            ("Service/shop", "uses.0", "x".into()),
            ("Service/shop", "copies", Value::Int(1)),
            ("Service/none", "copies", Value::Int(3)),
        ] {
            l.set("ann", label, path, to).await.unwrap_err();
        }
        assert_eq!((l.all(), l.row().patches.len()), (before, 0));
        let mut long = set("Service/shop", "copies", Value::Int(3), false);
        if let EnvRequest::Patch { for_ms, .. } = &mut long {
            *for_ms = 8 * 24 * HOUR;
        }
        assert_eq!(l.plan("ann", long).await.unwrap_err().code, "TooLong");
    });
}
#[test]
fn production_takes_no_patch() {
    paused(async {
        let l = Lab::new(&tree(1, &[]), false).await;
        let says = |s| *l.m.courier.mode.lock().unwrap() = Some(s);
        says(Says::Production);
        let f = l.set("ann", "Service/shop", "copies", Value::Int(3)).await.unwrap_err();
        assert_eq!(f.code, "NotATestInstallation");
        // One that lies there already can go all the same.
        says(Says::Test);
        l.set("ann", "Service/shop", "copies", Value::Int(3)).await.unwrap();
        says(Says::Production);
        l.drop("ann", None).await.unwrap();
        assert_eq!(l.spec("Service/shop", "copies"), Value::Int(1));
    });
}
/// Missing or unreadable is never "there is no patch".
#[test]
fn patches_that_nobody_can_read_hold_the_target() {
    paused(async {
        for n in 0..3 {
            let l = Lab::new(&tree(1, &[]), false).await;
            l.set("ann", "Service/shop", "copies", Value::Int(3)).await.unwrap();
            match n {
                0 => l.damage(|_| None).await,
                1 => l.damage(|r| Some(r.damaged())).await,
                _ => l.damage(|r| Some(r.from_a_newer_release())).await,
            }
            sleep_ms(3 * HOUR).await;
            l.commit(&tree(2, &[]), "c2").await;
            assert_eq!(l.state().await, "Patched");
            assert_eq!(l.spec("Service/shop", "copies"), Value::Int(3), "{n}");
            assert!(!l.list().await[0].unreadable.is_empty());
            let f = l.set("ann", "Service/shop", "copies", Value::Int(4)).await.unwrap_err();
            assert_eq!(f.code, "PatchUnreadable");
            // A person ends it. The files are applied again, also without a new commit.
            assert!(matches!(l.drop("ann", None).await.unwrap(), Reply::Done(_)));
            assert!(l.row().again);
            l.commit(&tree(1, &[]), "c1").await;
            assert_eq!(
                (l.state().await.as_str(), l.spec("Service/shop", "copies")),
                ("Applied", Value::Int(1))
            );
            assert!(!l.row().again);
        }
    });
}
/// The core dies at each of the first writes while a patch is laid and dropped.
#[test]
fn a_core_that_dies_leaves_all_of_a_patch_or_nothing() {
    paused(async {
        let (mut laid, mut not) = (0, 0);
        for n in 1..12 {
            for after in [false, true] {
                let Lab { m, c } = Lab::new(&tree(1, &[]), false).await;
                std::mem::drop(c);
                let dead = Lab { c: m.start(n, after), m: m.clone() };
                let work = async {
                    dead.set("ann", "Service/shop", "copies", Value::Int(3)).await.unwrap();
                    dead.drop("ann", None).await.unwrap();
                };
                let _ = tokio::time::timeout(std::time::Duration::from_secs(5), work).await;
                std::mem::drop(dead);
                let l = Lab { c: m.run(), m };
                let there = !l.row().patches.is_empty();
                let is = l.spec("Service/shop", "copies");
                assert_eq!(is, Value::Int(if there { 3 } else { 1 }), "{n} {after}");
                let list = l.list().await;
                assert_eq!(list.len(), usize::from(there));
                assert!(list.iter().all(|p| p.unreadable.is_empty()), "{list:?}");
                if there {
                    laid += 1
                } else {
                    not += 1
                }
                sleep_ms(2 * HOUR + 10_000).await;
                assert_eq!(l.spec("Service/shop", "copies"), Value::Int(1));
            }
        }
        assert!(laid > 0 && not > 0, "{laid} {not}");
    });
}
/// A patch says what it means. Whatever else is odd in the target is not its business, and never a reason to delete.
#[test]
fn what_a_patch_does_not_name_is_left_alone() {
    paused(async {
        let l = Lab::new(&tree(1, &[DISK]), false).await;
        let old = l.object("Volume/disk").unwrap();
        let mut tx = l.c.db.tx("test");
        tx.save(Some(&old), &kermanich_model::Object { state: State::Detached, ..old.clone() });
        l.c.db.commit(tx).await.unwrap();
        let p = l.set("ann", "Service/shop", "copies", Value::Int(3)).await.unwrap();
        assert_eq!((p.lines.len(), p.waits_for.len()), (1, 0), "{p:?}");
        assert_eq!(l.object("Volume/disk").unwrap().state, State::Detached);
        l.drop("ann", None).await.unwrap();
        assert_eq!(l.object("Volume/disk").unwrap().state, State::Detached);
    });
}
