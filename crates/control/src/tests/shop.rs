//! The web shop of the end-to-end test, with a small node and a small database engine.
use super::{node::FakeNode, *};
use crate::{
    db::{OpKind, OpRow},
    sources::Found,
    world::sleep_ms,
};
use kermanich_model::{Action, Loss, Object, PlanLine, State};
use kermanich_proto::{
    client::WhyLine,
    engine::{
        Again, Call, Child, Connection, Effect, Found as Thing, Manifest, Next, Outcome, Perform, PlanInput,
        Reading, Step, Subject, TypeInfo,
    },
    secrets::Hidden,
};
use std::{path::Path, time::Duration};

/// Databases by object, with the same steps as the real engine.
#[derive(Default)]
pub struct Postgres(pub Mutex<BTreeMap<Id, String>>);
fn yaml(text: &str) -> Value {
    let files = Tree::from([
        ("t/target.yaml".into(), format!("target: {TARGET}\ninstallation: e2e\nnamespace: /x\n").into()),
        ("t/x.yaml".into(), format!("kind: Service\nname: x\nspec:\n{text}").into()),
    ]);
    load(&files, "t").unwrap().objects[0].spec.clone()
}
fn extensions(o: &Object) -> Vec<String> {
    let all = o.spec.get("extensions").and_then(Value::as_list).unwrap_or_default();
    all.iter().filter_map(|e| e.as_text().map(str::to_owned)).collect()
}
impl Engine for Postgres {
    fn describe(&self) -> Manifest {
        let t = TypeInfo {
            kind: "Postgres".into(),
            classes: vec![],
            longest_call_seconds: 60,
            listing_delay_seconds: 0,
            maturity: None,
        };
        Manifest {
            name: "postgres".into(),
            version: "0".into(),
            types: vec![t],
            child_kinds: ["Service", "Volume", "Secret"].map(Into::into).into(),
            needs_network: false,
            in_cloud: false,
            program: kermanich_proto::version::Program::this(),
        }
    }
    fn check(&self, _: &kermanich_model::Object) -> Vec<Fault> {
        vec![]
    }
    fn next(&self, s: &Subject) -> Next {
        let o = &s.object;
        // As the real engine, it says how often the data was made anew; a test sets that in its memory.
        let made = o.engine_state.get("made").and_then(Value::as_int);
        let mut memory = o.engine_state.as_map().cloned().unwrap_or_default();
        if s.operation.as_deref() == Some("rotate") {
            memory.insert("rotates".into(), Value::Int(s.now as i64 + 60_000));
        }
        let rotates = memory.get("rotates").and_then(Value::as_int).is_some_and(|t| t > s.now as i64);
        let next = |step, connection| Next {
            engine_state: Value::Map(memory.clone()),
            status: made.map_or(Value::Null, |m| Value::map([("dataGeneration", Value::Int(m))])),
            connection,
            ..Next::new(step)
        };
        let call = |step: &str, effect, loss| {
            Step::Call(Call {
                step: step.into(),
                effect,
                again: Again::Name,
                target: s.handle.clone(),
                loss,
                longest_seconds: 60,
                request: Value::Null,
            })
        };
        let found = matches!(s.reading, Some(Reading::Found { .. }));
        if o.state == State::Retiring {
            let step = match () {
                () if found => {
                    call("drop-database", Effect::Delete, Loss::Named("the whole database".into()))
                }
                () if s.children.iter().any(|c| c.state == State::Wanted) => Step::Children(vec![]),
                () => Step::Gone,
            };
            return next(step, None);
        }
        let child = |kind: &str, name: &str, spec, shared| Child {
            kind: kind.into(),
            name: name.into(),
            spec,
            shared,
        };
        let service = "  copies: 1
  oneVersionOnly: true
  ports: [{name: postgres, port: 5432, to: postgres}]
  pod:
    containers:
      postgres:
        image: r.example/pg@sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa
        ports: {postgres: 5432}
        resources: {cpu: 100m, memory: 512Mi}
  uses: [{ref: Volume/pg-data, at: /var/lib/postgresql}, {ref: Secret/pg-admin, at: /secrets/admin}]
";
        let secret = |access: &str| {
            yaml(&format!(
                "  source: {{generate: {{keys: {{password: {{password: 32}}}}}}}}\n  onLoss: reissue\n{access}"
            ))
        };
        let mut want = vec![
            child("Volume", "pg-data", yaml("  size: 10Gi\n  keepAfterDelete: 30m\n"), true),
            child(
                "Secret",
                "pg-admin",
                secret("  access: [{to: Service/pg}]\n  keepFor: Volume/pg-data\n"),
                true,
            ),
            child("Service", "pg", yaml(service), true),
            child("Secret", &format!("{}-app", o.name), secret(""), false),
        ];
        // Logins of before, as many as a test sets in its memory.
        let old = o.engine_state.get("old").and_then(Value::as_int).unwrap_or(0);
        want.extend((0..old).map(|n| child("Secret", &format!("{}-old-{n}", o.name), secret(""), false)));
        let wanted = || s.children.iter().filter(|c| c.state == State::Wanted);
        if wanted().count() != want.len() {
            return next(Step::Children(want), None);
        }
        if let Some(c) = wanted().find(|c| !c.is_ready()) {
            return next(Step::Wait { seconds: 2, why: format!("{} is not ready", c.label()) }, None);
        }
        if !found {
            return next(call("create-database", Effect::Create, Loss::Nothing), None);
        }
        if rotates {
            return next(Step::Wait { seconds: 5, why: "copies still hold the old password".into() }, None);
        }
        let app = s.children.iter().find(|c| c.name.ends_with("-app")).unwrap();
        let role = |user: &str| {
            let password = Value::Secret {
                secret: app.id.clone(),
                version: crate::courier::version(app),
                key: "password".into(),
            };
            BTreeMap::from([
                ("username".to_owned(), user.into()),
                ("password".into(), password),
                ("port".into(), 5432.into()),
            ])
        };
        let roles =
            [("app", "a"), ("reader", "r"), ("owner", "o")].map(|(k, u)| (k.to_owned(), role(u))).into();
        next(Step::Settled { recheck_seconds: 300 }, Some(Connection { roles, default_role: "app".into() }))
    }
    fn read<'a>(&'a self, s: &'a Subject) -> BoxFuture<'a, Reading> {
        Box::pin(async {
            match self.0.lock().unwrap().get(&s.object.id) {
                // Like the real one, with a line for each extension. A test names one in its memory that is missing.
                Some(h) => {
                    let missing = s.object.engine_state.get("missing").and_then(Value::as_text);
                    let there = extensions(&s.object)
                        .into_iter()
                        .map(|e| (e.clone(), Value::Bool(missing != Some(&e))));
                    let values = Value::map([("extensions", Value::Map(there.collect()))]);
                    Reading::Found { handle: h.clone(), values }
                }
                None => Reading::NotFound,
            }
        })
    }
    fn plan<'a>(&'a self, i: &'a PlanInput) -> BoxFuture<'a, Result<Vec<PlanLine>, Fault>> {
        let (Some(b), Some(o)) = (&i.before, &i.after) else { return Box::pin(async { Ok(vec![]) }) };
        let old = extensions(&b.object);
        let new = extensions(o).into_iter().filter(|e| !old.contains(e)).map(|e| {
            let mut l = PlanLine::new(o.label(), Action::Change);
            l.path = format!("spec.extensions.{e}");
            (l.before, l.after) = (Value::Bool(false), Value::Bool(true));
            l
        });
        let new = new.collect();
        Box::pin(async { Ok(new) })
    }
    fn perform<'a>(&'a self, p: &'a Perform) -> BoxFuture<'a, Outcome> {
        Box::pin(async {
            sleep_ms(50).await;
            let (mut all, id) = (self.0.lock().unwrap(), p.subject.object.id.clone());
            let handle = match p.call.effect {
                Effect::Create => Some(all.entry(id.clone()).or_insert(format!("db-{id}")).clone()),
                _ => {
                    all.remove(&id);
                    None
                }
            };
            Outcome::Done { handle, reading: None }
        })
    }
    fn find<'a>(&'a self, p: &'a Perform) -> BoxFuture<'a, Result<Vec<Thing>, Fault>> {
        Box::pin(async {
            let id = &p.subject.object.id;
            let one = |h: &String| Thing {
                handle: h.clone(),
                object: Some(id.clone()),
                installation: None,
                summary: String::new(),
            };
            Ok(self.0.lock().unwrap().get(id).map(one).into_iter().collect())
        })
    }
    /// Like the real one: it knows no server without an object.
    fn list<'a>(&'a self, _: &'a str) -> BoxFuture<'a, Result<Vec<Thing>, Fault>> {
        Box::pin(async {
            Err(Fault::new("CannotList", "databases live on servers that only an object names"))
        })
    }
}

/// The repository of the end-to-end test itself.
fn repo() -> Tree {
    fn walk(root: &Path, at: &Path, out: &mut Tree) {
        for e in std::fs::read_dir(at).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                walk(root, &p, out);
            } else {
                let text = std::fs::read_to_string(&p).unwrap();
                let image = format!("r.example/shop@sha256:{}", "b".repeat(64));
                let name = p.strip_prefix(root).unwrap().to_str().unwrap().to_owned();
                out.insert(name, text.replace("IMAGE", &image).into());
            }
        }
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../e2e/build1/repo");
    let mut out = Tree::new();
    walk(&root, &root, &mut out);
    out
}
pub const SHOP: &str = "packages/shop/shop.yaml";
pub fn edit(t: &mut Tree, file: &str, from: &str, to: &str) {
    let s = String::from_utf8(t[file].clone()).unwrap();
    assert!(s.contains(from), "{from}");
    t.insert(file.into(), s.replacen(from, to, 1).into());
}

pub struct Shop {
    pub m: Machine,
    pub node: FakeNode,
    core: Option<Core>,
    pub link: JoinSet<()>,
    pub files: Tree,
    commits: usize,
    _node: JoinSet<()>,
}
impl Shop {
    pub fn new(seed: u64) -> Shop {
        Shop::of(Machine::new(seed))
    }
    pub fn of(mut m: Machine) -> Shop {
        m.engines = vec![("postgres", Arc::new(Postgres::default()))];
        let (node, _node) = FakeNode::new(&m);
        let mut s = Shop { m, node, core: None, link: JoinSet::new(), files: repo(), commits: 0, _node };
        s.start(i64::MAX, false);
        s
    }
    pub fn start(&mut self, fuse: i64, after: bool) {
        self.link = JoinSet::new();
        self.core = None;
        let c = self.m.start(fuse, after);
        self.link = self.node.connect(c.links.clone());
        self.core = Some(c);
    }
    pub fn core(&self) -> &Core {
        self.core.as_ref().unwrap()
    }
    pub fn found(&self, f: Found) {
        let look = Look {
            repository: "git".into(),
            folder: "targets/dev".into(),
            seen: format!("{:040}", self.commits),
            found: f,
        };
        self.m.sources.0.lock().unwrap().push(look);
    }
    /// Commits the files and syncs.
    pub async fn commit(&mut self) -> Result<Reply, Fault> {
        self.commits += 1;
        self.found(match load(&self.files, "targets/dev") {
            Ok(l) => Found::Loaded(Box::new(l)),
            Err(e) => panic!("{e}"),
        });
        self.core().ask(Request::Sync { target: None }).await
    }
    pub async fn until(&self, seconds: u64, what: &str, mut f: impl AsyncFnMut() -> bool) {
        for _ in 0..seconds * 2 {
            if f().await {
                return;
            }
            sleep_ms(500).await;
        }
        let v = self.core().db.view();
        for o in v.all_objects() {
            println!(
                "{} {:?} {:?} {:?}",
                o.label(),
                o.state,
                o.conditions.iter().map(|c| &c.text).collect::<Vec<_>>(),
                o.engine_state
            );
        }
        panic!("{what}: not within {seconds} s. {:?}", self.core().status().await);
    }
    pub async fn settles(&self, seconds: u64) {
        self.until(seconds, "settles", async || self.core().settled().await).await;
    }
    pub async fn why(&self, label: &str) -> Vec<WhyLine> {
        let r = Request::Why { namespace: "/shop".into(), label: label.into() };
        match self.core().ask(r).await {
            Ok(Reply::Why(w)) => w,
            x => panic!("{x:?}"),
        }
    }
    pub fn state(&self, label: &str) -> Option<State> {
        self.core().db.view().named(&target_id(), label).map(|o| o.state)
    }
    pub fn fine(&self) {
        self.node.see(|s| {
            assert_eq!(s.wrong, Vec::<String>::new());
            assert_eq!(s.outages, 0);
        });
    }
    /// Permits everything that waits.
    pub async fn allow(&self) -> Vec<String> {
        let ops = self.core().db.view().rows::<OpRow>("");
        let mut done = vec![];
        for op in ops.into_iter().filter(|o| o.kind == OpKind::Permit { at: None }) {
            self.core().approve(&op.id).await.unwrap();
            done.push(format!("{} {}", op.label, op.step));
        }
        done
    }
}

/// The steps of `e2e/build1/inside.sh` that need no real machine.
#[test]
fn the_shop_from_a_commit() {
    paused(async {
        let mut s = Shop::new(1);
        s.commit().await.unwrap();
        s.settles(300).await;
        assert_eq!(s.node.ready("Service/shop").len(), 3);
        assert_eq!(s.node.ready("Service/uploads").len(), 1);
        let migrated = || s.node.see(|n| n.done("Job/migrate"));
        sleep_ms(5_000).await;
        assert_eq!(migrated(), 1);
        s.fine();
        let v = s.core().db.view();
        let edge = s.node.see(|n| n.edge.clone().unwrap());
        let paths: Vec<&str> = edge.hosts[0].rules.iter().map(|r| r.path.as_str()).collect();
        assert_eq!((edge.hosts[0].hosts[0].as_str(), &paths[..]), ("shop.test", &["/uploads", "/"][..]));
        let shop = v.named(&target_id(), "Service/shop").unwrap();
        let names = shop.status.get("names").unwrap().clone();
        assert_eq!(names, Value::List(vec!["shop.shop.e2e.internal".into()]));
        for (label, limit) in [("Service/shop", 10_000), ("Postgres/orders", 1)] {
            let r = Request::History { namespace: "/shop".into(), label: label.into(), limit };
            let Ok(Reply::History(h)) = s.core().ask(r).await else { panic!() };
            assert!(h.len() <= limit as usize && !h.is_empty());
        }

        // Twelve: a quiet time writes nothing, and the same commit again has no plan.
        sleep_ms(15_000).await;
        let quiet = s.core().db.view().revision();
        s.commits -= 1;
        s.commit().await.unwrap();
        sleep_ms(600_000).await;
        assert_eq!(s.core().db.view().revision(), quiet);

        // Four: new settings reach every copy, one copy first, and nobody notices.
        let old = s.node.ready("Service/shop");
        edit(&mut s.files, SHOP, "payByInvoice: false", "payByInvoice: true");
        s.commit().await.unwrap();
        sleep_ms(4_000).await;
        assert!(old.iter().all(|c| s.node.ready("Service/shop").contains(c)), "the first copy comes alone");
        s.settles(120).await;
        let new = s.node.ready("Service/shop");
        assert!(new.len() == 3 && old.iter().all(|c| !new.contains(c)));
        s.fine();

        // Five: a version that does not start leaves the old copies alone and says why.
        edit(&mut s.files, SHOP, "args: [serve]", "args: [broken]");
        s.commit().await.unwrap();
        s.settles(180).await;
        let why = s.why("Service/shop").await;
        println!("{why:#?}");
        assert!(why[0].cause.contains("was rejected") && why[0].next.contains("commit"));
        assert!(why[0].cause.contains("no such command: broken"));
        assert_eq!(s.node.ready("Service/shop"), new);
        edit(&mut s.files, SHOP, "args: [broken]", "args: [serve]");
        s.commit().await.unwrap();
        s.settles(180).await;
        assert_eq!(s.node.ready("Service/shop"), new, "going back needs no new copies");
        s.fine();

        // Eleven: a secret that a person supplies is nowhere in the store.
        edit(&mut s.files, "targets/dev/target.yaml", "target:", "# planted\ntarget:");
        let planted = "kind: Secret\nname: planted\nspec:\n  source: {import: {keys: [value]}}\n  access: [{to: Service/shop}]\n";
        s.files.insert("targets/dev/planted.yaml".into(), planted.into());
        edit(
            &mut s.files,
            SHOP,
            "as: SESSION}",
            "as: SESSION}\n    - {ref: Secret/planted, at: /secrets/planted}",
        );
        s.commit().await.unwrap();
        s.until(60, "asks for the value", async || {
            s.why("Service/shop").await.iter().any(|w| w.next.contains("kermanich secret set Secret/planted"))
        })
        .await;
        assert_eq!(s.node.ready("Service/shop").len(), 3);
        let keys = vec![("value".to_owned(), Hidden::new(b"marker-1234".to_vec()))];
        s.core()
            .ask(Request::SetSecret { namespace: "/shop".into(), name: "planted".into(), keys })
            .await
            .unwrap();
        s.settles(120).await;
        assert_eq!(*s.m.courier.values.lock().unwrap(), [b"marker-1234".to_vec()]);
        let v = s.core().db.view();
        let all = format!("{:?} {:?} {:?}", v.all_objects(), v.audit(), s.core().status().await);
        assert!(!all.contains("marker-1234") && all.contains("planted"));
        s.fine();

        // Twelve: the secret store has lost it. The question says how to end it, and the running copies are left alone.
        let v = s.core().db.view();
        let ns = v.namespace_at("/shop").unwrap();
        let lost = crate::builtin::secret::what(&v.named(&ns.id, "Secret/planted").unwrap(), 1);
        assert!(s.m.courier.there.lock().unwrap().remove(&lost));
        let running = s.node.ready("Service/shop");
        let asked = |s: &Shop| {
            s.core().db.view().rows::<OpRow>("").into_iter().find_map(|o| match o.kind {
                OpKind::Question { code, question, answer: None, .. } if code == "SecretLost" => {
                    Some(question)
                }
                _ => None,
            })
        };
        s.until(900, "a question", async || asked(&s).is_some()).await;
        assert!(asked(&s).unwrap().contains("kermanich secret set Secret/planted -n /shop --key value"));
        assert_eq!(s.node.ready("Service/shop"), running);
        let keys = vec![("value".to_owned(), Hidden::new(b"marker-1234".to_vec()))];
        let again = Request::SetSecret { namespace: "/shop".into(), name: "planted".into(), keys };
        s.core().ask(again).await.unwrap();
        s.until(600, "nobody is asked any more", async || asked(&s).is_none()).await;
        s.settles(180).await;
        assert_eq!(s.node.ready("Service/shop").len(), 3);
        s.fine();
    });
}

const DATABASE: &str = "packages/shop/database.yaml";
const OWNER: &str = "    - {to: Job/migrate, role: owner}\n";
const PLAIN: &str = "{ref: Postgres/orders, as: DB}";
fn users(s: &Shop) -> BTreeSet<String> {
    let ready = s.node.ready("Service/shop");
    s.node.see(|n| {
        let env = ready.iter().flat_map(|c| &n.copies[c].a.containers[0].env);
        env.filter(|e| e.0 == "DB_USERNAME").map(|e| format!("{:?}", e.1)).collect()
    })
}
fn as_user(u: &str) -> BTreeSet<String> {
    [format!("{:?}", kermanich_proto::node::EnvValue::Text(u.into()))].into()
}
/// Whoever stands in `access` gets what stands there, and no more.
#[test]
fn a_program_gets_the_roles_of_its_entries() {
    paused(async {
        let mut s = Shop::new(21);
        let entry = |role: &str| format!("{OWNER}    - {{to: Service/shop, role: {role}}}\n");
        let notes = async |s: &Shop| {
            let l = load(&s.files, "targets/dev").unwrap();
            let p =
                s.core().planner.apply(&l, &from("targets/dev"), None).await.map_err(|e| format!("{e:?}"));
            p.map(|p| p.notes.join("\n"))
        };
        // Not listed: `app`, as ever.
        notes(&s).await.unwrap();
        s.settles(300).await;
        assert_eq!(users(&s), as_user("a"));
        let copies = s.node.ready("Service/shop");

        // Listed as reader, and it asks for `app`: refused with both ways out, and nothing changes.
        edit(&mut s.files, DATABASE, OWNER, &entry("reader"));
        let said = notes(&s).await.unwrap_err();
        for part in [
            "needs Postgres/orders as `app`, because it names no role",
            "gives Service/shop only `reader`",
            "`access: reader` here",
            "`{to: Service/shop, role: app}` there",
        ] {
            assert!(said.contains(part), "{part}: {said}");
        }
        sleep_ms(120_000).await;
        assert_eq!(s.node.ready("Service/shop"), copies);

        // The first way out. The plan says what the program still knows, once.
        let listed = s.files.clone();
        edit(&mut s.files, SHOP, PLAIN, "{ref: Postgres/orders, as: DB, access: reader}");
        let said = notes(&s).await.unwrap();
        assert!(said.contains("Service/shop loses `app` of Postgres/orders, and still knows"), "{said}");
        assert!(!said.contains("Job/migrate"), "{said}");
        s.settles(300).await;
        assert_eq!(users(&s), as_user("r"));
        assert!(!notes(&s).await.unwrap().contains("loses"));
        // The database goes on saying it, also after a restart of the core.
        let known = |s: &Shop| {
            let o = super::contract::object(s.core(), "Postgres/orders");
            let is = o.conditions.into_iter().filter(|c| c.reason == "TakenAway");
            is.map(|c| c.text).collect::<Vec<_>>()
        };
        let text = "Service/shop still knows the password of `app`";
        assert_eq!(known(&s), [text]);
        s.start(i64::MAX, false);
        sleep_ms(600_000).await;
        assert_eq!(known(&s), [text]);
        let said = format!("{:?}", s.core().status().await);
        assert!(said.contains(text) && said.contains("kermanich operate Postgres/orders rotate"), "{said}");

        // The second: two entries add up.
        s.files = listed;
        let both = entry("reader") + "    - {to: Service/shop, role: app}\n";
        edit(&mut s.files, DATABASE, &entry("reader"), &both);
        assert!(!notes(&s).await.unwrap().contains("loses"));
        s.settles(300).await;
        assert_eq!(users(&s), as_user("a"));
        assert!(known(&s).is_empty(), "it may have it again");

        // A rotation ends it.
        let rotate = async |s: &Shop| {
            let (namespace, label) = ("/shop".into(), "Postgres/orders".into());
            s.core().ask(Request::Operate { namespace, label, operation: "rotate".into() }).await.unwrap()
        };
        let (free, both) = (s.files.clone(), both);
        let mut taken = free.clone();
        edit(&mut taken, DATABASE, &both, &entry("reader"));
        edit(&mut taken, SHOP, PLAIN, "{ref: Postgres/orders, as: DB, access: reader}");
        s.files = taken.clone();
        notes(&s).await.unwrap();
        assert_eq!(known(&s), [text]);
        sleep_ms(30_000).await;
        rotate(&s).await;
        sleep_ms(30_000).await;
        assert_eq!(known(&s), [text], "the old login is not locked yet");
        s.until(120, "the rotation ends", async || known(&s).is_empty()).await;

        // One that had begun before may have given out the new password already.
        s.files = free;
        notes(&s).await.unwrap();
        sleep_ms(120_000).await;
        rotate(&s).await;
        sleep_ms(20_000).await;
        s.files = taken;
        notes(&s).await.unwrap();
        sleep_ms(300_000).await;
        assert_eq!(known(&s), [text]);
        rotate(&s).await;
        s.until(120, "the next one ends", async || known(&s).is_empty()).await;
        s.fine();
    });
}
async fn remember(s: &Shop, key: &str, value: Value) {
    let before = super::contract::object(s.core(), "Postgres/orders");
    let mut after = before.clone();
    after.engine_state = Value::map([(key, value)]);
    let mut tx = s.core().db.tx("test");
    tx.save(Some(&before), &after);
    s.core().db.commit(tx).await.unwrap();
}
/// The spec has a list of extensions, and the engine reads a map. Only the lines of the engine can be compared.
#[test]
fn extensions_as_planned_are_no_wrong_plan() {
    paused(async {
        let mut s = Shop::new(32);
        s.commit().await.unwrap();
        s.settles(300).await;
        let plain = String::from_utf8(s.files[DATABASE].clone()).unwrap();
        assert!(plain.contains("spec:\n"), "{plain}");
        let says = async |s: &mut Shop, list: &str| {
            let with = plain.replacen("spec:\n", &format!("spec:\n  extensions: [{list}]\n"), 1);
            s.files.insert(DATABASE.into(), with.into());
            s.commit().await.unwrap();
            s.settles(300).await;
            let o = super::contract::object(s.core(), "Postgres/orders");
            assert_eq!(extensions(&o).join(", "), list);
            o.condition("PlanWasWrong").map(|c| c.text.clone())
        };
        for list in ["pg_trgm", "pg_trgm, citext", "citext", "hstore", ""] {
            assert_eq!(says(&mut s, list).await, None, "{list}");
        }
        // One that is really not there is still found.
        remember(&s, "missing", "citext".into()).await;
        let said = says(&mut s, "pg_trgm, citext").await.expect("a wrong plan");
        assert!(said.contains("spec.extensions.citext"), "{said}");
    });
}
/// The brake for many deletes can hold back what a database no longer needs. The database runs, so it is ready, and
/// `why` still names every question.
#[test]
fn what_nobody_needs_any_more_does_not_make_it_unready() {
    paused(async {
        const DB: &str = "Postgres/orders";
        let mut s = Shop::new(31);
        s.commit().await.unwrap();
        s.settles(300).await;
        remember(&s, "old", 12.into()).await;
        s.until(120, "all are there", async || s.state("Secret/orders-old-11") == Some(State::Wanted)).await;
        s.settles(300).await;
        remember(&s, "old", 0.into()).await;
        let waits = |s: &Shop| {
            let all = s.core().db.view().rows::<OpRow>("");
            all.into_iter().filter(|o| o.kind == OpKind::Permit { at: None }).count()
        };
        s.until(120, "the brake asks", async || waits(&s) == 12).await;
        sleep_ms(400_000).await;
        assert!(super::contract::object(s.core(), DB).is_ready());
        let why = s.why(DB).await;
        assert_eq!(why.len(), 12, "{why:?}");
        assert!(why.iter().all(|w| w.what.contains("orders-old-") && w.next.contains("kermanich approve")));
        // Time is no permit, and neither is a new start.
        sleep_ms(2 * 3_600_000).await;
        s.start(i64::MAX, false);
        sleep_ms(120_000).await;
        assert_eq!((waits(&s), s.state("Secret/orders-old-0")), (12, Some(State::Retiring)));
        assert_eq!(s.allow().await.len(), 12);
        s.until(120, "they go", async || s.state("Secret/orders-old-0").is_none()).await;
        s.commit().await.unwrap();
        s.settles(300).await;
        assert!(s.why(DB).await[0].cause.contains("as described"));
        s.fine();
    });
}
/// Whoever may read the backups of a database is always named, and it is no login.
#[test]
fn to_restore_from_a_database_is_no_login() {
    paused(async {
        let mut s = Shop::new(23);
        s.commit().await.unwrap();
        let mut o = super::contract::object(s.core(), "Postgres/orders");
        let other = "Postgres/orders-again";
        let may = |o: &Object, role: &str| crate::compile::may(o, other, role);
        assert!(!may(&o, "restore") && !may(&o, "owner") && may(&o, "app"));
        let entry = Value::map([("to", other.into()), ("role", "restore".into())]);
        let Value::Map(spec) = &mut o.spec else { panic!("a map") };
        spec.insert("access".into(), Value::List(vec![entry]));
        assert!(may(&o, "restore") && !may(&o, "app"), "it gives no right on the living one");

        edit(&mut s.files, SHOP, PLAIN, "{ref: Postgres/orders, as: DB, access: restore}");
        let l = load(&s.files, "targets/dev").unwrap();
        let e = s.core().planner.apply(&l, &from("targets/dev"), None).await.map(drop).unwrap_err();
        assert!(format!("{e:?}").contains("is no login for a program"), "{e:?}");
    });
}
/// A release before took such an entry and gave `app` all the same. After an upgrade the program runs on, and
/// a copy that breaks is replaced. Only the next apply of the files says no.
#[test]
fn an_upgrade_takes_no_role_from_a_running_program() {
    paused(async {
        let mut s = Shop::new(22);
        let shop = String::from_utf8(s.files[SHOP].clone()).unwrap();
        let count = shop.split("---\n").find(|t| t.starts_with("kind: Job")).unwrap();
        let count = count.replace("name: migrate", "name: count").replace("  runOnce: orders-1\n", "");
        let count = count.replace(", access: owner", "");
        s.files.insert("packages/shop/count.yaml".into(), count.into());
        s.commit().await.unwrap();
        s.settles(300).await;
        let before = s.files.clone();
        let old = super::contract::object(s.core(), "Postgres/orders");
        let mut listed = old.clone();
        let entry = |to: &str, role: &str| Value::map([("to", to.into()), ("role", role.into())]);
        let list = vec![
            entry("Job/migrate", "owner"),
            entry("Service/shop", "reader"),
            entry("Job/count", "reader"),
        ];
        let Value::Map(spec) = &mut listed.spec else { panic!("a map") };
        spec.insert("access".into(), Value::List(list));
        let mut tx = s.core().db.tx("the release before");
        tx.save(Some(&old), &listed);
        s.core().db.commit(tx).await.unwrap();

        let copies = s.node.ready("Service/shop");
        s.start(i64::MAX, false);
        sleep_ms(600_000).await;
        assert_eq!(s.node.ready("Service/shop"), copies, "no copy was stopped");
        assert_eq!(users(&s), as_user("a"));

        // Until somebody applies a plan, `status`, `get` and `why` say what will change with it.
        const SAYS: &str = "Service/shop uses `app`, and `access` does not give it";
        async fn told(s: &Shop) -> [bool; 3] {
            let (namespace, label) = ("/shop".to_owned(), "Postgres/orders".to_owned());
            let get = Request::Get { namespace: namespace.clone(), label: label.clone() };
            let mut out = [false; 3];
            for (i, r) in [Request::Status, get, Request::Why { namespace, label }].into_iter().enumerate() {
                out[i] = format!("{:?}", s.core().ask(r).await.unwrap()).contains(SAYS);
            }
            out
        }
        assert_eq!(told(&s).await, [true; 3]);
        assert!(super::contract::object(s.core(), "Service/shop").is_ready());
        let run = Request::Run { namespace: "/shop".into(), job: "count".into(), parameters: vec![] };
        s.core().ask(run).await.unwrap();
        s.until(120, "a job can still run", async || s.node.see(|n| n.done("Job/count")) == 1).await;

        // More copies than before: the program can still be started with what it has.
        let shop = super::contract::object(s.core(), "Service/shop");
        let mut more = shop.clone();
        let Value::Map(spec) = &mut more.spec else { panic!("a map") };
        spec.insert("copies".into(), Value::Int(4));
        let mut tx = s.core().db.tx("a person");
        tx.save(Some(&shop), &more);
        s.core().db.commit(tx).await.unwrap();
        s.until(300, "a fourth copy", async || s.node.ready("Service/shop").len() == 4).await;
        assert_eq!(users(&s), as_user("a"));

        edit(&mut s.files, DATABASE, OWNER, &format!("{OWNER}    - {{to: Service/shop, role: reader}}\n"));
        let l = load(&s.files, "targets/dev").unwrap();
        let e = s.core().planner.apply(&l, &from("targets/dev"), None).await.map(drop).unwrap_err();
        assert!(format!("{e:?}").contains("only `reader`"), "{e:?}");
        sleep_ms(60_000).await;
        assert_eq!(s.node.ready("Service/shop").len(), 4, "a refusal stops nothing");
        assert_eq!(told(&s).await, [true; 3]);
        s.files = before;
        s.commit().await.unwrap();
        assert_eq!(told(&s).await, [false; 3], "the files give everybody `app` again");
        s.fine();
    });
}

/// The login for a private registry: who may have it, where it goes, and what a new password does.
#[test]
fn a_login_for_a_private_registry() {
    paused(async {
        let mut s = Shop::new(12);
        let image = |f: &Tree| {
            let t = String::from_utf8(f[SHOP].clone()).unwrap();
            t.split("image: ").nth(1).unwrap().split_whitespace().next().unwrap().to_owned()
        };
        let host = kermanich_model::registry::repository(&image(&s.files)).0;
        let secret = |registry: &str, access: &str, source: &str| -> Vec<u8> {
            format!(
                "kind: Secret\nname: images\nspec:\n  registry: {registry}\n  loginAt: login.example.com\n  source: {{{source}}}\n  \
                 access: [{access}]\n"
            )
            .into()
        };
        let import = "import: {keys: [username, password]}";
        const FILE: &str = "targets/dev/images.yaml";
        const PULL: &str = "{to: Service/shop, role: pull}";
        s.files.insert(FILE.into(), secret(&host, PULL, import));
        edit(&mut s.files, SHOP, "  pod:\n", "  pod:\n    logins: [Secret/images]\n");
        let good = s.files.clone();
        let why_not = async |s: &mut Shop| match s.commit().await {
            Err(f) => format!("{f:?}"),
            Ok(_) => format!("{:?}", s.core().status().await),
        };
        let twice = secret(&host, PULL, import);
        for (file, content, reason) in [
            (FILE, secret("ghcr.io/acme", PULL, import), "no image comes from there"),
            (FILE, secret(&format!("https://{host}"), PULL, import), "is no registry like"),
            (FILE, secret(&host, "", import), "does not list Service/shop"),
            (FILE, secret(&host, PULL, "generate: {keys: {password: {password: 32}}}"), "of a login is"),
        ] {
            s.files = good.clone();
            s.files.insert(file.into(), content);
            let said = why_not(&mut s).await;
            assert!(said.contains(reason), "{reason}: {said}");
        }
        s.files = good.clone();
        s.files.insert("targets/dev/twice.yaml".into(), {
            let t = String::from_utf8(twice).unwrap();
            t.replace("name: images", "name: more").into()
        });
        edit(&mut s.files, SHOP, "[Secret/images]", "[Secret/images, Secret/more]");
        let said = why_not(&mut s).await;
        assert!(said.contains("is already a login for"), "{said}");
        // `pull` is not enough to give the password to the program.
        s.files = good.clone();
        edit(&mut s.files, SHOP, "as: SESSION}", "as: SESSION}\n    - {ref: Secret/images, as: X}");
        let said = why_not(&mut s).await;
        assert!(said.contains("needs Secret/images as `read`"), "{said}");

        s.files = good;
        s.commit().await.unwrap();
        s.until(60, "asks for the login", async || {
            s.why("Service/shop").await.iter().any(|w| w.next.contains("kermanich secret set Secret/images"))
        })
        .await;
        assert!(s.node.ready("Service/shop").is_empty());
        let set = async |password: &str| {
            let hidden = |t: &str| Hidden::new(t.as_bytes().to_vec());
            let keys = vec![("username".to_owned(), hidden("me")), ("password".to_owned(), hidden(password))];
            s.core().ask(Request::SetSecret { namespace: "/shop".into(), name: "images".into(), keys }).await
        };
        set("marker-one").await.unwrap();
        s.settles(300).await;
        let copies = s.node.ready("Service/shop");
        assert_eq!(copies.len(), 3);
        let v = s.core().db.view();
        let id = v.named(&target_id(), "Secret/images").unwrap().id;
        s.node.see(|n| {
            for c in copies.iter().map(|c| &n.copies[c].a) {
                assert!(c.needs.contains(&"registry-logins".to_owned()));
                assert_eq!((&c.logins[0].secret, c.logins[0].registry.as_str()), (&id, host.as_str()));
                assert_eq!(c.logins[0].login_at.as_deref(), Some("login.example.com"));
                assert!(c.secrets.iter().all(|x| x.secret != id), "it is no value for the program");
            }
        });
        let versions = |s: &Shop| {
            let p = s.core().links.placements.now();
            let of = |c: &kermanich_proto::secrets::PlacedCopy| {
                c.secrets.iter().filter(|x| x.secret == id).map(|x| x.version).collect::<Vec<_>>()
            };
            p.copies
                .iter()
                .map(|c| (c.copy.clone(), of(c)))
                .filter(|c| !c.1.is_empty())
                .collect::<BTreeMap<_, _>>()
        };
        assert_eq!(versions(&s), copies.iter().map(|c| (c.clone(), vec![1])).collect());
        let holders = v.object(&id).unwrap().status.get("holders").cloned();
        assert_eq!(holders, Some(3.into()));

        // A new password is there for the next pull, and nothing starts again.
        set("marker-two").await.unwrap();
        sleep_ms(60_000).await;
        assert_eq!(s.node.ready("Service/shop"), copies);
        assert_eq!(versions(&s), copies.iter().map(|c| (c.clone(), vec![2])).collect());
        let v = s.core().db.view();
        let all = format!("{:?} {:?} {:?}", v.all_objects(), v.audit(), s.core().status().await);
        assert!(!all.contains("marker-"));
        s.fine();
    });
}

#[test]
fn broken_empty_removed_returned() {
    paused(async {
        let mut s = Shop::new(2);
        s.commit().await.unwrap();
        s.settles(300).await;
        let ids = |s: &Shop| s.core().db.view().all_objects().into_iter().map(|o| o.id).collect::<Vec<_>>();
        let (before, copies) = (ids(&s), s.node.see(|n| n.started));

        s.commits += 1;
        let e = kermanich_file::FileError {
            file: "targets/dev/bad.yaml".into(),
            line: 1,
            what: "not closed".into(),
        };
        s.found(Found::Broken(vec![e]));
        s.core().ask(Request::Sync { target: Some("dev".into()) }).await.unwrap();
        let status = format!("{:?}", s.core().status().await);
        assert!(status.contains("bad.yaml") && status.contains("Held"));
        assert!(!s.core().settled().await);

        for (f, state) in [
            (Found::Unreachable("no route".into()), State::Wanted),
            (Found::HistoryChanged, State::Wanted),
            (Found::Removed, State::Detached),
            (Found::Unchanged, State::Detached),
        ] {
            s.commits += 1;
            s.found(f);
            s.core().ask(Request::Sync { target: None }).await.unwrap();
            sleep_ms(120_000).await;
            assert!(s.core().db.view().all_objects().iter().all(|o| o.state == state));
            assert_eq!(s.node.ready("Service/shop").len(), 3);
        }
        assert!(s.why("Postgres/orders").await[0].cause.contains("detached"));
        // Also after a restart nothing touches what is detached.
        s.start(i64::MAX, false);
        sleep_ms(120_000).await;
        s.commit().await.unwrap();
        s.settles(180).await;
        assert_eq!(ids(&s), before);
        assert_eq!(s.node.see(|n| n.started), copies, "nothing was started again");
        s.fine();
    });
}

#[test]
fn removing_a_database_waits_for_a_person() {
    paused(async {
        let mut s = Shop::new(3);
        s.commit().await.unwrap();
        s.settles(300).await;
        s.files.remove("packages/shop/database.yaml");
        edit(&mut s.files, SHOP, "    - {ref: Postgres/orders, as: DB}\n", "");
        let text = String::from_utf8(s.files[SHOP].clone()).unwrap();
        let rest: Vec<&str> = text.split("---\n").filter(|d| !d.contains("name: migrate")).collect();
        s.files.insert(SHOP.into(), rest.join("---\n").into());
        s.commit().await.unwrap();
        sleep_ms(600_000).await;
        assert_eq!(s.state("Postgres/orders"), Some(State::Wanted));
        assert!(s.node.ready("Service/pg").len() == 1, "the server runs until a person agrees");
        assert_eq!(s.allow().await, ["Postgres/orders drop-database"]);
        s.until(180, "it goes", async || s.state("Postgres/orders").is_none()).await;
        s.settles(180).await;
        assert!(s.node.ready("Service/pg").is_empty());
        // Its disk has a permit of its own, and even then it can be brought back for a while.
        assert_eq!(s.allow().await, ["Volume/pg-data trash"]);
        s.settles(180).await;
        sleep_ms(20 * 60_000).await;
        let at =
            |s: &Shop| s.node.see(|n| n.volumes.values().map(|v| format!("{:?}", v.1)).collect::<Vec<_>>());
        assert!(at(&s).contains(&"Trashed".to_owned()));
        sleep_ms(20 * 60_000).await;
        assert!(at(&s).contains(&"Trashed".to_owned()), "destroying asks once more");
        assert_eq!(s.allow().await, ["Volume/pg-data destroy"]);
        assert_eq!(s.state("Secret/pg-admin"), Some(State::Retiring), "its password goes after it");
        s.until(180, "the disk goes", async || s.state("Volume/pg-data").is_none()).await;
        // Nothing is lost with it, but two of nine objects within an hour are many.
        // The secret looks once a minute whether the disk is gone.
        sleep_ms(90_000).await;
        assert_eq!(s.allow().await, ["Secret/pg-admin destroy"]);
        s.until(180, "then its password", async || s.state("Secret/pg-admin").is_none()).await;
        assert!(at(&s).contains(&"Destroyed".to_owned()));
        s.settles(60).await;
        s.fine();
    });
}

/// The old disk takes only the old password of the administrator.
#[test]
fn a_database_that_comes_back_still_has_its_password() {
    paused(async {
        let mut s = Shop::new(4);
        s.commit().await.unwrap();
        s.settles(300).await;
        let admin = |s: &Shop| {
            let v = s.core().db.view();
            let o = v.of_kind("Secret").into_iter().find(|o| o.name == "pg-admin").unwrap();
            (o.id.clone(), crate::courier::version(&o), o.state)
        };
        let before = admin(&s);
        let all = s.files.clone();
        s.files.remove("packages/shop/database.yaml");
        edit(&mut s.files, SHOP, "    - {ref: Postgres/orders, as: DB}\n", "");
        let text = String::from_utf8(s.files[SHOP].clone()).unwrap();
        let rest: Vec<&str> = text.split("---\n").filter(|d| !d.contains("name: migrate")).collect();
        s.files.insert(SHOP.into(), rest.join("---\n").into());
        s.commit().await.unwrap();
        sleep_ms(60_000).await;
        assert_eq!(s.allow().await, ["Postgres/orders drop-database"]);
        s.until(180, "it goes", async || s.state("Postgres/orders").is_none()).await;
        // Once while the disk waits for its permit, once while it is in the trash.
        s.settles(180).await;
        assert_eq!(admin(&s), (before.0.clone(), before.1, State::Retiring));
        assert_eq!(s.allow().await, ["Volume/pg-data trash"]);
        s.settles(180).await;
        sleep_ms(5 * 60_000).await;
        s.files = all;
        s.commit().await.unwrap();
        s.settles(300).await;
        assert_eq!(admin(&s), before);
        s.fine();
    });
}

/// The server of a database fails and comes back with nothing in it. What was read while it failed is about the one
/// before, so nobody hears "ready" about a database that is gone.
#[test]
fn a_server_that_comes_back_empty_is_looked_at_again() {
    paused(async {
        let pg = Arc::new(Postgres::default());
        let mut s = Shop::new(6);
        s.m.engines = vec![("postgres", pg.clone())];
        s.start(i64::MAX, false);
        s.commit().await.unwrap();
        s.settles(300).await;
        sleep_ms(120_000).await;
        let ready = |s: &Shop, l: &str| s.core().db.view().named(&target_id(), l).unwrap().is_ready();
        s.node.state.lock().unwrap().falls_over("Service/pg", s.m.world.now());
        s.until(60, "it is not ready", async || !ready(&s, "Postgres/orders")).await;
        assert_eq!(std::mem::take(&mut *pg.0.lock().unwrap()).len(), 1);
        s.until(60, "the server is back", async || ready(&s, "Service/pg")).await;
        let asks = |s: &Shop| {
            let all = s.core().db.view().rows::<OpRow>("");
            all.iter().any(|o| matches!(&o.kind, OpKind::Question { code, .. } if code == "DataMissing"))
        };
        for _ in 0..180 {
            assert!(!ready(&s, "Postgres/orders"), "it is gone, and is called ready");
            sleep_ms(500).await;
        }
        assert!(asks(&s) && pg.0.lock().unwrap().is_empty(), "a person decides about an empty one");
    });
}

/// Killed again and again in the middle of changes: never two writers, two runs or an outage.
#[test]
fn killed_during_changes() {
    let worlds = std::env::var("WORLDS").ok().and_then(|s| s.parse().ok()).unwrap_or(20);
    for seed in 0..worlds {
        paused(async move {
            let mut s = Shop::new(seed);
            let mut dice = fastrand::Rng::with_seed(seed);
            let mut pending = true;
            for i in 0..60 {
                if i % 6 == 5 {
                    let from = if i % 12 == 5 { "false" } else { "true" };
                    let to = if i % 12 == 5 { "true" } else { "false" };
                    edit(
                        &mut s.files,
                        SHOP,
                        &format!("payByInvoice: {from}"),
                        &format!("payByInvoice: {to}"),
                    );
                    pending = true;
                }
                if pending {
                    pending = tokio::time::timeout(Duration::from_secs(5), s.commit()).await.is_err();
                }
                sleep_ms(dice.u64(10..8_000)).await;
                s.start(dice.i64(1..40), dice.bool());
            }
            s.start(i64::MAX, false);
            s.commit().await.unwrap();
            s.settles(400).await;
            sleep_ms(20_000).await; // The last old copies leave.
            s.fine();
            assert_eq!(s.node.ready("Service/shop").len(), 3, "seed {seed}");
            assert_eq!(s.node.ready("Service/uploads").len(), 1);
            let runs = s.node.see(|n| n.done("Job/migrate"));
            assert_eq!(runs, 1, "seed {seed}");
            // The fifth is the migration, kept for its output.
            assert_eq!(s.node.see(|n| n.copies.len()), 6, "nothing is left over");
        });
    }
}
