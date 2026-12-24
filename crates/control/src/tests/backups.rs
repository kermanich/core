//! Backups of volumes: when they are made, who may, and which of them go. The place is simulated here, and the test
//! does the work of the member that leads.
use super::{
    cluster::{World4, program},
    *,
};
use crate::{
    db::VolumeRow,
    histories::{self, HistoryRow, Run, Testing, current},
    nodes::{self, MachineRow},
    world::sleep_ms,
};
use kermanich_proto::{
    backup::{
        Adoption, BackupOrder, BackupSaid, BackupTested, Chore, ChoreDone, ChoreKind, Found, Made, Moves,
        TestEnd,
    },
    cluster::{BackupView, ClusterReply, ClusterRequest},
    node::{VolumeIs, VolumeState, VolumeWant},
};

const H: u64 = 3_600_000;
const D: u64 = 24 * H;
const DISK: &str = "kind: Volume\nname: uploads\nspec:\n  size: 1Gi\n";
fn with(backup: &str) -> String {
    format!("{DISK}  backup: {backup}\n")
}
const DAILY: &str = "{every: 24h, keep: 10d}";

/// What lies in the bucket: a list for each repository, and what restic says about each backup that machines made.
#[derive(Default)]
struct Place(BTreeMap<(Id, u32), BTreeSet<String>>, BTreeMap<String, Found>);
impl Place {
    fn made(&mut self, volume: &Id, number: u32, f: Found) {
        self.0.entry((volume.clone(), number)).or_default().insert(f.id.clone());
        self.1.insert(f.id.clone(), f);
    }
    fn found(&self, read: &BTreeSet<String>) -> Vec<Found> {
        read.iter().filter_map(|s| self.1.get(s).cloned()).collect()
    }
}

struct Home {
    w: World4,
    place: Place,
    /// Every chore that was given out.
    chores: Vec<Chore>,
}
impl Home {
    async fn new(seed: u64) -> Home {
        Home::with(seed, 2).await
    }
    async fn with(seed: u64, machines: u8) -> Home {
        Home::of(Machine::new(seed), machines).await
    }
    async fn of(m: Machine, machines: u8) -> Home {
        let w = World4::of(m, machines).await;
        w.nodes.iter().for_each(|n| n.0.state.lock().unwrap().files = 100);
        Home { w, place: Place::default(), chores: vec![] }
    }
    async fn root(&self, q: ClusterRequest) -> Result<ClusterReply, Fault> {
        let (tx, _rx) = mpsc::channel(100);
        match self.w.core().api.answer("root", Request::Cluster(q), &tx).await? {
            Reply::Cluster(r) => Ok(r),
            x => panic!("{x:?}"),
        }
    }
    /// A person agrees to everything that waits.
    async fn yes(&self) {
        for op in self.w.core().db.view().rows::<crate::db::OpRow>("") {
            if op.kind == (crate::db::OpKind::Permit { at: None }) && op.ended == 0 {
                self.w.core().approve(&op.id).await.unwrap();
            }
        }
    }
    /// The control plane is backed up.
    async fn saved(&self, to: &str) {
        let revision = self.w.core().db.view().revision();
        let b = BackupView {
            name: "b".into(),
            to: to.into(),
            member: "n1".into(),
            time: self.w.m.world.now(),
            revision,
            size: 1,
        };
        self.root(ClusterRequest::BackedUp(b)).await.unwrap();
    }
    async fn chore(&self) -> Option<Chore> {
        match self
            .root(ClusterRequest::BackupChore { member: "n1".into(), before: String::new() })
            .await
            .unwrap()
        {
            ClusterReply::BackupChore(c) => c,
            x => panic!("{x:?}"),
        }
    }
    async fn done(&self, c: &Chore, there: Result<BTreeSet<String>, String>) {
        let found = self.place.found(&c.read);
        let d = ChoreDone {
            volume: c.volume.clone(),
            number: c.number,
            there,
            id: c.id.clone(),
            found,
            taken: false,
        };
        self.root(ClusterRequest::BackupChoreDone(d)).await.unwrap();
    }
    /// What the machines have sent is in the place.
    fn arrive(&mut self) {
        for h in self.rows() {
            self.place.0.entry((h.volume.clone(), h.number)).or_default();
            for b in h.backups.iter().filter(|b| !b.seen && !b.lost) {
                let (id, at) = (b.id.clone(), b.at);
                self.place.made(&h.volume, h.number, Found { id, at, files: b.files, bytes: b.bytes });
            }
        }
    }
    /// The timer on the member that leads: the control plane first, then every chore.
    async fn member(&mut self) {
        self.saved("s3://example-backup/a").await;
        self.arrive();
        while let Some(c) = self.chore().await {
            let l = self.place.0.entry((c.volume.clone(), c.number)).or_default();
            if let ChoreKind::Tidy { snapshots } = &c.what {
                l.retain(|b| !snapshots.contains(b));
            }
            let l = l.clone();
            self.done(&c, Ok(l)).await;
            self.chores.push(c);
        }
    }
    /// The same history, without the programs around it: months pass in a moment.
    fn alone(self) -> Alone {
        let c = self.w.core().api.c.clone();
        let here = self.w.nodes.iter().map(|n| n.0.id.clone()).collect();
        let volume = self.rows()[0].volume.clone();
        Alone {
            c,
            here,
            volume,
            place: self.place,
            chores: vec![],
            runs: vec![],
            files: 100,
            bad: false,
            deaf: false,
            slow: false,
            test: TestEnd::Same { files: 100 },
            tests: 0,
            rotten: false,
            open: "",
            to: "s3://example-backup/a",
            before: "",
            number_one: vec![],
        }
    }
    fn rows(&self) -> Vec<HistoryRow> {
        self.w.core().db.view().rows("")
    }
    fn row(&self) -> HistoryRow {
        let v = self.w.core().db.view();
        current(&v, &self.w.object("Volume/uploads").id).expect("a history")
    }
    fn says(&self) -> String {
        let o = self.w.object("Volume/uploads");
        o.status.get("backup").and_then(Value::as_text).unwrap_or_default().to_owned()
    }
    fn told(&self) -> usize {
        let make = |o: &&BackupOrder| matches!(o, BackupOrder::Make { .. });
        self.w.nodes.iter().map(|n| n.0.see(|s| s.backups.iter().filter(make).count())).sum()
    }
    fn set(&self, f: impl Fn(&mut super::node::State)) {
        self.w.nodes.iter().for_each(|n| f(&mut n.0.state.lock().unwrap()));
    }
    /// A volume with a first good backup that was found in the place.
    async fn begun(seed: u64, backup: &str) -> Home {
        Home::begun_on(seed, 2, backup).await
    }
    async fn begun_on(seed: u64, machines: u8, backup: &str) -> Home {
        Home::with(seed, machines).await.begins(backup).await
    }
    async fn begins(self, backup: &str) -> Home {
        let mut h = self;
        h.saved("s3://example-backup/a").await;
        h.w.apply(&with(backup)).await;
        h.w.ready(120, "Volume/uploads").await;
        // The password is safe, then the repository is made, then a machine begins, then the backup is found.
        for _ in 0..3 {
            sleep_ms(60_000).await;
            h.member().await;
        }
        assert_eq!(h.row().backups.iter().filter(|b| b.seen).count(), 1, "{:?}", h.row());
        h
    }
}

/// Backups came with format 3. An upgrade to the next one that nobody has finished yet does not stop them.
#[test]
fn a_newer_format_that_waits_stops_no_backups() {
    paused(async {
        let mut m = Machine::new(57);
        m.store = MemoryStore::of_format(3);
        let mut h = Home::of(m, 2).await.begins(DAILY).await;
        for _ in 0..30 {
            sleep_ms(H).await;
            h.member().await;
        }
        assert!(h.row().backups.iter().filter(|b| b.seen).count() > 1, "{:?}", h.row());
        assert_eq!(h.w.core().db.view().format(), 3);
    });
}
#[test]
fn a_backup_waits_until_its_password_is_safe() {
    paused(async {
        let mut h = Home::new(1).await;
        h.saved("s3://example-backup/a").await;
        h.w.apply(&with(DAILY)).await;
        h.w.ready(120, "Volume/uploads").await;
        sleep_ms(2 * H).await;
        // No backup of the control plane since then, so there is nothing to begin.
        assert!(h.row().key_made && h.row().place.is_empty(), "{:?}", h.row());
        assert_eq!((h.chore().await, h.told()), (None, 0));
        assert!(h.says().starts_with("waits for a backup of the control plane"), "{}", h.says());
        h.saved("s3://example-backup/a").await;
        sleep_ms(30_000).await;
        let c = h.chore().await.unwrap();
        assert_eq!((&c.what, c.number), (&ChoreKind::Begin, 1));
        assert_eq!(h.told(), 0, "the repository is not there yet");
        // Nobody gets the same work twice, and a failure is said.
        assert_eq!(h.chore().await, None);
        h.done(&c, Err("the place does not answer".into())).await;
        assert_eq!(h.chore().await, None, "not at once again, or the member would never come to an end");
        sleep_ms(30_000).await;
        assert!(h.says().starts_with("not known: the place does not answer"), "{}", h.says());
        sleep_ms(2 * H).await;
        assert!(!h.row().begun && h.told() == 0);
        h.member().await;
        sleep_ms(60_000).await;
        assert_eq!(h.told(), 1);
        h.member().await;
        let b = &h.row().backups;
        assert!(b.len() == 1 && b[0].seen && b[0].files == 100, "{b:?}");
        h.w.fine();
    });
}

struct Alone {
    c: crate::builtin::Context,
    here: BTreeSet<Id>,
    volume: Id,
    place: Place,
    chores: Vec<ChoreKind>,
    /// Whether each of them read everything.
    runs: Vec<bool>,
    files: u64,
    /// Every backup fails.
    bad: bool,
    /// The list of the place cannot be read.
    deaf: bool,
    /// The member is still at it when it takes old ones away.
    slow: bool,
    /// How each test ends, and how many there were.
    test: TestEnd,
    tests: usize,
    /// Every check finds something.
    rotten: bool,
    /// Neither the tests nor the checks come to an end, whichever is named.
    open: &'static str,
    /// Where the backups of the installation go.
    to: &'static str,
    /// The place from before, which the member can still read.
    before: &'static str,
    /// The first history at many moments of its beginning.
    number_one: Vec<(HistoryRow, u64)>,
}
impl Alone {
    async fn half_hour(&mut self) {
        sleep_ms(H / 2).await;
        histories::step(&self.c, &self.here).await;
        self.note();
        let v = self.c.db.view();
        let mut tx = self.c.db.tx("node");
        for node in &self.here {
            for o in histories::orders(&v, node) {
                if let BackupOrder::Test { run } = &o
                    && self.open != "test"
                {
                    self.tests += 1;
                    let said = BackupTested { run: run.clone(), took_ms: 60_000, end: self.test.clone() };
                    histories::tested(&v, &mut tx, node, &said);
                }
                let BackupOrder::Make { run, volume, number, whole, at, .. } = o else { continue };
                self.runs.push(whole);
                let snapshot = Value::text(run.as_str()).digest().repeat(2);
                let end = if self.bad {
                    Err("a file could not be read".to_owned())
                } else {
                    let (id, at) =
                        (snapshot.clone(), at.parse::<jiff::Timestamp>().unwrap().as_millisecond() as u64);
                    let f = Found { id, at, files: self.files, bytes: self.files * 1000 };
                    self.place.made(&volume, number, f);
                    Ok(Made { snapshot, files: self.files, bytes: self.files * 1000, sent: 1, took_ms: 1 })
                };
                histories::said(&v, &mut tx, node, &BackupSaid { run, end });
            }
        }
        if !tx.is_empty() {
            self.c.db.commit(tx).await.unwrap();
            self.note();
        }
        let b = BackupView {
            to: self.to.into(),
            time: self.c.db.world.now(),
            revision: self.c.db.view().revision(),
            ..BackupView::default()
        };
        self.root(ClusterRequest::BackedUp(b)).await;
        let before = self.chores.len();
        while let ClusterReply::BackupChore(Some(c)) =
            self.root(ClusterRequest::BackupChore { member: "n1".into(), before: self.before.into() }).await
        {
            assert!(self.chores.len() < before + 50, "the same work again and again: {:?}", c.what);
            // Another installation may be alive and write to the place from before.
            assert!(c.place == self.to || c.place == self.before && c.what == ChoreKind::Look, "{c:?}");
            if self.slow && matches!(c.what, ChoreKind::Tidy { .. })
                || self.open == "check" && matches!(c.what, ChoreKind::Check { .. })
            {
                return self.chores.push(c.what);
            }
            let l = self.place.0.entry((c.volume.clone(), c.number)).or_default();
            if let ChoreKind::Tidy { snapshots } = &c.what {
                l.retain(|b| !snapshots.contains(b));
            }
            if self.open == "late" && c.what == ChoreKind::End {
                // One that nobody knew of is there, as the member would find it.
                l.insert("late".into());
            }
            let there = if self.deaf {
                Err("the list ended half way".into())
            } else if self.rotten && matches!(c.what, ChoreKind::Check { .. }) {
                Err("a pack is damaged".into())
            } else if self.open == "end" && c.what == ChoreKind::End {
                Err("the server for backups did not take the note".into())
            } else {
                Ok(l.clone())
            };
            let found = self.place.found(&c.read);
            self.chores.push(c.what);
            let (volume, number, id) = (c.volume, c.number, c.id);
            let d = ChoreDone { volume, number, there, id, found, taken: false };
            self.root(ClusterRequest::BackupChoreDone(d)).await;
            self.note();
        }
        // With the row goes the password. So as long as anything lies there, the row does.
        for ((volume, number), _) in self.place.0.iter().filter(|x| !x.1.is_empty()) {
            let has = |r: &HistoryRow| r.volume == *volume && r.number == *number;
            assert!(self.rows().iter().any(has), "nobody can read history {number} any more");
        }
    }
    /// What a backup of the control plane from this moment would have.
    fn note(&mut self) {
        if self.number_one.len() < 200 {
            let row = self.rows().into_iter().find(|r| r.number == 1);
            self.number_one.extend(row.map(|r| (r, self.c.db.world.now())));
        }
    }
    async fn root(&self, q: ClusterRequest) -> ClusterReply {
        let r = histories::answer(&self.c, "root", &q).await;
        match r {
            Some(r) => r.unwrap(),
            None => crate::backup::answer(&self.c.db, &self.c.nodes, "root", &q).await.unwrap().unwrap(),
        }
    }
    async fn days(&mut self, n: u64) {
        for _ in 0..n * 48 {
            self.half_hour().await;
        }
    }
    fn rows(&self) -> Vec<HistoryRow> {
        self.c.db.view().rows("")
    }
    fn row(&self) -> HistoryRow {
        current(&self.c.db.view(), &self.volume).expect("a history")
    }
    fn there(&mut self, number: u32) -> &mut BTreeSet<String> {
        self.place.0.get_mut(&(self.volume.clone(), number)).unwrap()
    }
    fn tidied(&self) -> usize {
        self.chores.iter().filter(|c| matches!(c, ChoreKind::Tidy { .. })).count()
    }
}

#[test]
fn a_backup_is_brought_back_for_trial() {
    paused(async {
        let mut h = Home::begun(61, DAILY).await;
        sleep_ms(60_000).await;
        h.member().await;
        sleep_ms(30_000).await;
        let says = |h: &Home| {
            let o = h.w.object("Volume/uploads");
            o.status.get("backupTest").and_then(Value::as_text).unwrap_or_default().to_owned()
        };
        assert!(
            says(&h).ends_with("came back in 3 min: 100 files, all equal"),
            "the first one: {}",
            says(&h)
        );
        // A signature of the machine may still be good before that.
        sleep_ms(21 * 60_000).await;
        h.member().await;
        assert!(
            h.chores.iter().any(|c| matches!(&c.what, ChoreKind::Check { part, .. } if part == "5G")),
            "{:?}",
            h.chores
        );
        h.w.fine();

        let mut h = h.alone();
        h.days(42).await;
        assert!((5..=7).contains(&h.tests), "one a week: {}", h.tests);
        let checks = h.chores.iter().filter(|c| matches!(c, ChoreKind::Check { .. })).count();
        assert!((5..=7).contains(&checks), "one a week: {checks}");
        let tidied = h.tidied();
        assert!(tidied > 0 && histories::troubles(&h.c.db.view(), h.c.db.world.now()).is_empty());

        // The new ones do not come back. So the old ones stay, a person hears it, and it is tried again each day.
        h.test = TestEnd::Failed("two.txt: other content".into());
        while !h.row().broken {
            h.days(1).await;
        }
        (h.tests, h.chores) = (0, vec![]);
        h.days(21).await;
        assert!((19..=22).contains(&h.tests) && h.tidied() == 0, "{} {}", h.tests, h.tidied());
        let all = histories::troubles(&h.c.db.view(), h.c.db.world.now());
        assert!(all.len() == 1 && all[0].0.ends_with("Volume/uploads/test"), "{all:?}");
        assert!(all[0].1.contains("does not come back: two.txt"), "{all:?}");
        // Nobody knows is another thing: they go, and after two weeks a person hears it.
        h.test = TestEnd::NotTried("there is no room".into());
        h.days(10).await;
        let all = histories::troubles(&h.c.db.view(), h.c.db.world.now());
        assert!(h.tidied() > 0 && all.len() == 1 && all[0].1.contains("was not tested for"), "{all:?}");
        h.test = TestEnd::Same { files: 100 };
        h.days(2).await;
        assert_eq!(histories::troubles(&h.c.db.view(), h.c.db.world.now()), []);
    });
}

/// What is there of backups and snapshots is not the rule in the files.
#[test]
fn a_rule_for_a_volume_that_is_there_is_no_wrong_plan() {
    paused(async {
        let mut h = Home::new(68).await;
        h.saved("s3://example-backup/a").await;
        h.w.apply(DISK).await;
        h.w.ready(120, "Volume/uploads").await;
        h.w.apply(&format!("{DISK}  snapshots: {{every: 1h, keep: 2d}}\n")).await;
        sleep_ms(60_000).await;
        let o = h.w.object("Volume/uploads");
        assert!(o.condition("PlanWasWrong").is_none(), "{:?}", o.conditions);
        h.w.apply(&with(DAILY)).await;
        sleep_ms(60_000).await;
        h.member().await;
        sleep_ms(60_000).await;
        let o = h.w.object("Volume/uploads");
        assert!(o.condition("PlanWasWrong").is_none() && h.row().every.is_some(), "{:?}", o.conditions);
    });
}
/// A slow one must not look like one that does nothing.
#[test]
fn a_person_sees_how_far_a_backup_is() {
    paused(async {
        let mut h = Home::begun(66, DAILY).await.alone();
        h.days(1).await;
        h.open = "test";
        let node = h.here.first().unwrap().clone();
        let words = async |h: &Alone, node: &Id, run: &Id, files: u64, held: u8| {
            let mut tx = h.c.db.tx("node");
            let m = Moves { files, of: 200, bytes: 30, of_bytes: 100, held };
            histories::moves(&h.c.db.view(), &mut tx, node, run, &m);
            if !tx.is_empty() {
                h.c.db.commit(tx).await.unwrap();
            }
            histories::look(&h.c.db.view(), &h.row().volume)
        };
        // One that has begun, as `step` would write it.
        let run = Id::fresh();
        let mut tx = h.c.db.tx("test");
        let begun = h.c.db.world.now();
        let one = Run {
            id: run.clone(),
            node: node.clone(),
            since: begun,
            until: begun + H,
            whole: false,
            stop: false,
            test: None,
        };
        tx.put(HistoryRow { run: Some(one), testing: None, ..h.row() });
        h.c.db.commit(tx).await.unwrap();
        let seen = words(&h, &Id::fresh(), &run, 60, 0).await;
        assert!(!seen.said().0.contains("One is being made"), "another machine cannot say it: {seen:?}");
        let seen = words(&h, &node, &run, 60, 0).await;
        let far = "One is being made: 60 of 200 files and 30 % of the bytes";
        assert!(seen.said().0.ends_with(far), "{seen:?}");
        let seen = words(&h, &node, &run, 61, 97).await;
        assert!(seen.said().0.ends_with("it waits for memory most of the time"), "{seen:?}");
        // The test of it is another run.
        let mut tx = h.c.db.tx("test");
        let (id, node) = (Id::fresh(), node.clone());
        let t = Testing {
            id: id.clone(),
            node: node.clone(),
            since: begun,
            until: begun + H,
            of: begun,
            stop: false,
        };
        tx.put(HistoryRow { run: None, testing: Some(t), ..h.row() });
        h.c.db.commit(tx).await.unwrap();
        let seen = words(&h, &node, &Id::fresh(), 90, 0).await;
        assert!(seen.said().1.contains("is being tested. Before that"), "{seen:?}");
        let seen = words(&h, &node, &id, 90, 0).await;
        assert!(seen.said().1.contains("comes back for that: 90 of 200 files"), "{seen:?}");
    });
}

#[test]
fn no_backup_begins_during_a_test_or_a_check() {
    paused(async {
        let mut h = Home::begun(65, "{every: 1h, keep: 3d}").await.alone();
        h.days(1).await;
        h.open = "check";
        let until = async |h: &mut Alone, what: &str, f: &dyn Fn(&HistoryRow) -> bool| {
            for _ in 0..9 * 48 {
                if f(&h.row()) {
                    return;
                }
                h.half_hour().await;
            }
            panic!("{what}: {:?}", h.row());
        };
        let is_check =
            |r: &HistoryRow| r.chore.as_ref().is_some_and(|c| matches!(c.what, ChoreKind::Check { .. }));
        until(&mut h, "a check", &is_check).await;
        // What began before it may end.
        h.half_hour().await;
        let runs = h.runs.len();
        for _ in 0..10 {
            h.half_hour().await;
        }
        assert!(is_check(&h.row()));
        assert_eq!(h.runs.len(), runs, "restic would call one that is added in between damaged");
        // A member that never says anything does not stop the backups for ever.
        until(&mut h, "the check is given up", &|r| r.unsound.contains("did not end")).await;
        h.open = "test";
        until(&mut h, "a test", &|r| r.testing.is_some()).await;
        let runs = h.runs.len();
        for _ in 0..10 {
            h.half_hour().await;
        }
        assert_eq!(h.runs.len(), runs, "the snapshot is still needed");
        let test = h.row().testing.unwrap();
        let end = async |h: &Alone, node: &Id| {
            let mut tx = h.c.db.tx("node");
            let said = BackupTested { run: test.id.clone(), took_ms: 1, end: TestEnd::Same { files: 1 } };
            histories::tested(&h.c.db.view(), &mut tx, node, &said);
            if !tx.is_empty() {
                h.c.db.commit(tx).await.unwrap();
            }
        };
        end(&h, &Id::fresh()).await;
        assert!(h.row().testing.is_some(), "another machine cannot say it");
        // Its machine is away.
        let here = std::mem::take(&mut h.here);
        for _ in 0..5 {
            h.half_hour().await;
        }
        let r = h.row();
        assert!(r.testing.is_none() && r.untested.contains("did not answer") && !r.broken, "{r:?}");
        h.here = here;
        end(&h, &test.node).await;
        assert!(h.row().untested.contains("did not answer"), "too late");
    });
}

/// Whoever has the password reads everything. So a person signs, and it is open for an hour and on one machine.
#[test]
fn the_password_leaves_only_with_a_signature() {
    paused(async {
        let h = Home::begun(64, DAILY).await;
        let api = h.w.core().api.clone();
        let namespace = h.row().name.trim_end_matches("/Volume/uploads").to_owned();
        let ask = async || {
            let (label, member) = ("Volume/uploads".into(), "n1".into());
            let q = ClusterRequest::BackupKeys { namespace: namespace.clone(), label, member };
            histories::answer(&api.c, "root", &q).await.unwrap()
        };
        let given = || {
            let (key, v) = (h.row().key, h.w.core().db.view());
            histories::placed(&v).0.iter().filter(|c| c.secrets.contains(&key)).count()
        };
        assert_eq!(ask().await.unwrap_err().code, "NeedsSignature");
        let said = api.operate("root", &namespace, "Volume/uploads", "backup-key").await.unwrap();
        assert!(format!("{said:?}").contains("waits for: kermanich approve"), "{said:?}");
        sleep_ms(60_000).await;
        assert_eq!((ask().await.unwrap_err().code.as_str(), given()), ("NeedsSignature", 0));
        h.yes().await;
        sleep_ms(60_000).await;
        assert_eq!(given(), 0, "signed, and nobody has asked for it");
        let (label, member) = ("Volume/uploads".into(), "n1".into());
        let q = ClusterRequest::BackupKeys { namespace: namespace.clone(), label, member };
        let other = histories::answer(&api.c, "alice", &q).await.unwrap();
        assert_eq!(
            other.unwrap_err().code,
            "NotAllowed",
            "it goes to a machine, and only root there reads it"
        );
        let ClusterReply::BackupKeys(l) = ask().await.unwrap() else { panic!() };
        assert!(l.len() == 1 && l[0].key == h.row().key && given() == 1, "{l:?}");
        // Not from a restored core either, which may have come back within the hour.
        crate::backup::hold(&h.w.core().db, &BackupView::default()).await.unwrap();
        assert_eq!((ask().await.unwrap_err().code.as_str(), given()), ("NeedsSignature", 0));
        sleep_ms(H).await;
        assert_eq!((ask().await.unwrap_err().code.as_str(), given()), ("NeedsSignature", 0));
        let audit = h.w.core().db.view().audit();
        assert!(audit.iter().any(|a| a.what == "the password of its backups is given out"));
        h.w.fine();
    });
}

#[test]
fn a_damaged_place_keeps_the_old_ones() {
    paused(async {
        let mut h = Home::begun(62, DAILY).await.alone();
        h.days(30).await;
        assert!(h.tidied() > 0);
        (h.rotten, h.chores) = (true, vec![]);
        h.days(21).await;
        let checks = h.chores.iter().filter(|c| matches!(c, ChoreKind::Check { .. })).count();
        assert!((13..=22).contains(&checks), "again each day: {checks}");
        let row = h.row();
        assert!(row.unsound == "a pack is damaged" && row.backups.iter().all(|b| b.seen), "{row:?}");
        let last = h.chores.iter().rposition(|c| matches!(c, ChoreKind::Tidy { .. }));
        assert!(last.is_none_or(|l| l < 40), "nothing goes after the first bad one: {:?}", h.chores);
        let all = histories::troubles(&h.c.db.view(), h.c.db.world.now());
        assert!(all.len() == 1 && all[0].1.contains("a pack is damaged"), "{all:?}");
        // A person wants to know it exactly.
        h.rotten = false;
        let namespace = h.row().name.trim_end_matches("/Volume/uploads").to_owned();
        assert!(h.c.db.view().namespace_at(&namespace).is_some(), "{:?}", h.row().name);
        let label = "Volume/uploads".to_owned();
        h.root(ClusterRequest::CheckBackups { namespace, label }).await;
        h.days(1).await;
        assert!(
            h.chores.iter().any(
                |c| matches!(c, ChoreKind::Check { part, known } if part == "100%" && !known.is_empty())
            )
        );
        assert!(!h.row().check_all && h.row().unsound.is_empty());
        assert_eq!(histories::troubles(&h.c.db.view(), h.c.db.world.now()), []);
    });
}

#[test]
fn a_person_hears_that_no_new_ones_come() {
    paused(async {
        let mut h = Home::begun(63, DAILY).await.alone();
        h.days(3).await;
        h.bad = true;
        h.days(3).await;
        let all = histories::troubles(&h.c.db.view(), h.c.db.world.now());
        assert!(all.len() == 1 && all[0].0.ends_with("/behind"), "{all:?}");
        assert!(all[0].1.contains("is 3 days old") || all[0].1.contains("is 2 days old"), "{all:?}");
    });
}

#[test]
fn one_each_day_and_old_ones_go() {
    paused(async {
        let mut h = Home::begun(2, DAILY).await.alone();
        h.days(9).await;
        assert!((9..=11).contains(&h.runs.len()), "one a day: {}", h.runs.len());
        assert_eq!(h.tidied(), 0, "none is old yet");
        h.days(52).await;
        let row = h.row();
        let here = h.there(1).clone();
        // Old ones go once a week, so there are up to eight more than ten.
        assert!((10..=19).contains(&here.len()), "{}", here.len());
        assert_eq!(here, row.backups.iter().map(|b| b.id.clone()).collect());
        let now = h.c.db.world.now();
        assert!(row.backups.iter().all(|b| now - b.at < 19 * D), "{:?}", row.backups);
        // Every file is read again once in 30 days. The first one was before.
        assert_eq!(h.runs.iter().filter(|w| **w).count(), 2);
    });
}

#[test]
fn nobody_writes_while_old_ones_go() {
    paused(async {
        let mut h = Home::begun(11, "{every: 1h, keep: 1d}").await.alone();
        h.slow = true;
        while h.tidied() == 0 {
            h.half_hour().await;
        }
        let n = h.runs.len();
        for _ in 0..20 {
            h.half_hour().await;
        }
        assert_eq!((h.runs.len(), h.tidied()), (n, 1), "ten hours, and one is due each hour");
        // It never says that it has ended. After twelve hours that counts as a failure, and there is time for new ones
        // before the next try.
        for _ in 0..5 {
            h.half_hour().await;
        }
        assert!(h.row().untidy.contains("did not end its work"), "{:?}", h.row());
        for _ in 0..40 {
            h.half_hour().await;
        }
        assert!(h.runs.len() >= n + 20 && h.tidied() == 1, "{} after {n}", h.runs.len());
        // The next one works, and a person sees no trouble any more.
        h.slow = false;
        h.days(2).await;
        assert!(h.tidied() > 1 && h.row().untidy.is_empty(), "{:?}", h.row());
    });
}

#[test]
fn a_machine_makes_one_at_a_time() {
    paused(async {
        let mut h = Home::with(12, 1).await;
        h.saved("s3://example-backup/a").await;
        h.set(|s| s.cannot = vec!["answer"]);
        let two = with(DAILY).replace("name: uploads", "name: more");
        h.w.apply(&format!("{}---\n{two}", with(DAILY))).await;
        h.w.ready(120, "Volume/uploads").await;
        h.w.ready(120, "Volume/more").await;
        for _ in 0..4 {
            sleep_ms(60_000).await;
            h.member().await;
        }
        let rows = h.rows();
        assert!(rows.len() == 2 && rows.iter().all(|h| h.begun), "{rows:?}");
        assert_eq!(rows.iter().filter(|h| h.run.is_some()).count(), 1, "{rows:?}");
        // The test of the first one belongs to its work: the other one waits.
        h.set(|s| s.cannot = vec!["end a test"]);
        h.w.start();
        h.w.until(300, "a test", || h.rows().iter().any(|h| h.testing.is_some())).await;
        sleep_ms(H).await;
        let rows = h.rows();
        assert!(rows.iter().all(|h| h.run.is_none()), "{rows:?}");
        assert_eq!(rows.iter().filter(|h| h.testing.is_some()).count(), 1, "{rows:?}");
        h.set(|s| s.cannot.clear());
        h.w.start();
        h.w.until(300, "both", || h.rows().iter().all(|h| h.backups.len() == 1)).await;
        // Nobody has listed the place since. A person may want to know at once whether it is good.
        let row = h.rows().remove(0);
        assert!(!row.backups[0].seen);
        let (namespace, label) = row.name.split_once("/Volume/").unwrap();
        let q =
            ClusterRequest::CheckBackups { namespace: namespace.into(), label: format!("Volume/{label}") };
        histories::answer(&h.w.core().api.c, "root", &q).await.unwrap().unwrap();
        h.w.fine();
    });
}

#[test]
fn while_no_new_ones_come_the_old_ones_stay() {
    paused(async {
        let mut h = Home::begun(3, DAILY).await.alone();
        h.days(8).await;
        let before = h.there(1).len();
        h.bad = true;
        h.days(60).await;
        assert_eq!(h.there(1).len(), before, "they are all that there is");
        assert_eq!(h.row().last.unwrap().why, "a file could not be read");
        assert!(h.runs.len() < 60 * 26, "not again at once: {}", h.runs.len());
        h.bad = false;
        h.days(1).await;
        // Good again, and all others are too old. Half of what there should be stays in any case.
        assert!((5..=6).contains(&h.there(1).len()), "{}", h.there(1).len());
        h.days(30).await;
        assert!(h.there(1).len() >= 10);
    });
}

#[test]
fn an_emptied_volume_does_not_empty_its_backups() {
    paused(async {
        let mut h = Home::begun(4, DAILY).await.alone();
        h.days(3).await;
        h.files = 3;
        h.days(60).await;
        let full = h.row().backups.iter().filter(|b| b.files == 100).count();
        assert_eq!(full, 1, "the last full one is still there");
        assert!(h.tidied() > 3);
    });
}

/// A restore and `member alone` ask an OpenBao for each of these. One that is not in the list is lost without a word.
#[test]
fn the_password_of_the_backups_counts_as_a_secret() {
    paused(async {
        let mut h = Home::begun(7, DAILY).await.alone();
        h.days(2).await;
        let all = crate::backup::every_secret(&h.c.db.view());
        let row = h.row();
        let named = all.iter().find(|x| x.1 == row.key).expect("the key of its backups");
        assert!(named.0.contains(&row.name), "{named:?}");
        let mut each: Vec<_> = all.iter().map(|x| &x.1).collect();
        each.sort();
        each.dedup();
        assert_eq!(each.len(), all.len(), "each once");
    });
}

#[test]
fn a_list_that_cannot_be_read_changes_nothing() {
    paused(async {
        let mut h = Home::begun(5, DAILY).await.alone();
        h.days(20).await;
        let (before, tidied) = (h.there(1).clone(), h.tidied());
        h.deaf = true;
        h.days(20).await;
        assert_eq!(h.tidied(), tidied, "nothing goes on old knowledge");
        assert!(before.is_subset(h.there(1)));
        assert_eq!(h.row().trouble, "the list ended half way");

        // Read again, and one is missing. That is said, and it is not made up for by anything.
        h.deaf = false;
        let gone = h.there(1).iter().next().unwrap().clone();
        let strange = "f".repeat(64);
        h.there(1).remove(&gone);
        h.there(1).insert(strange.clone());
        h.days(1).await;
        let row = h.row();
        assert!(row.backups.iter().find(|b| b.id == gone).is_none_or(|b| b.lost), "{row:?}");
        assert_eq!(row.strange, 1);
        h.days(30).await;
        assert!(h.there(1).contains(&strange), "nobody here made that one");
    });
}

#[test]
fn a_machine_that_says_nothing_blocks_for_two_hours() {
    paused(async {
        let mut h = Home::begun(6, "{every: 6h, keep: 5d}").await;
        h.set(|s| s.cannot = vec!["answer"]);
        h.w.until(8 * 3600, "a run", || h.row().run.is_some()).await;
        let run = h.row().run.unwrap();
        // Another machine cannot end it.
        let (v, mut tx) = (h.w.core().db.view(), h.w.core().db.tx("node"));
        let other = h.w.nodes.iter().map(|n| n.0.id.clone()).find(|id| *id != run.node).unwrap();
        let said = BackupSaid { run: run.id.clone(), end: Err("no".into()) };
        histories::said(&v, &mut tx, &other, &said);
        assert!(tx.is_empty());
        histories::said(&v, &mut tx, &run.node, &said);
        assert!(!tx.is_empty(), "(control)");
        // As long as its machine is there it may take its time.
        sleep_ms(10 * H).await;
        assert_eq!(h.row().run.unwrap().id, run.id);
        let i = h.w.nodes.iter().position(|n| n.0.id == run.node).unwrap();
        h.w.power_off(i);
        sleep_ms(3 * H).await;
        assert_eq!(h.row().run, None);
        assert_eq!(h.row().last.unwrap().why, "its machine did not answer any more");
        assert!(
            h.says().starts_with("behind: ") && h.says().contains("the last good one is from"),
            "{}",
            h.says()
        );
        // The end of a run that nobody waits for changes nothing.
        let n = h.row().backups.len();
        h.set(|s| s.cannot.clear());
        h.w.power_on(i);
        h.w.until(3 * 3600, "a new one", || h.row().backups.len() > n).await;
        h.member().await;
        h.w.fine();
    });
}

#[test]
fn a_new_core_goes_on_with_the_same_run() {
    paused(async {
        let mut h = Home::begun(7, DAILY).await;
        h.set(|s| s.cannot = vec!["answer"]);
        h.w.until(26 * 3600, "a run", || h.row().run.is_some()).await;
        let run = h.row().run.unwrap().id;
        h.set(|s| s.cannot.clear());
        h.w.start();
        h.w.until(60, "its end", || h.row().run.is_none()).await;
        let id = Value::text(run.as_str()).digest().repeat(2);
        assert_eq!(h.row().backups.last().unwrap().id, id);
        h.w.fine();
    });
}

#[test]
fn after_a_restore_it_writes_elsewhere() {
    paused(async {
        let mut h = Home::begun(8, DAILY).await;
        let old = h.row();
        let from = BackupView { name: "b".into(), member: "n1".into(), ..BackupView::default() };
        crate::backup::hold(&h.w.core().db, &from).await.unwrap();
        h.w.start();
        sleep_ms(D).await;
        assert_eq!((h.chore().await, h.row().run), (None, None), "nothing before a person has said it");
        let q = ClusterRequest::Release { reason: "they are off".into(), dead: vec![] };
        h.root(q).await.unwrap();
        let new = h.row();
        assert!(new.number == 2 && new.key != old.key && new.backups.is_empty(), "{new:?}");
        h.w.fine();
        let mut h = h.alone();
        h.bad = true;
        h.days(40).await;
        assert_eq!(h.there(1).len(), 1, "the old ones stay until there is a new one");
        h.bad = false;
        h.days(4).await;
        assert!(h.there(2).len() >= 3);
        // Then the old ones go as everything old does, and their password with them.
        h.days(8).await;
        assert!(h.there(1).is_empty());
        assert!(h.rows().iter().all(|r| r.number == 2), "{:?}", h.rows());
    });
}

impl Alone {
    /// The whole installation comes back with this row, and its backups go to `to` from now on.
    async fn restored(&mut self, row: &HistoryRow, at: u64, to: &'static str) {
        let mut tx = self.c.db.tx("test");
        for r in self.rows() {
            match r.number {
                1 => tx.put(HistoryRow { rev: r.rev, ..row.clone() }),
                _ => tx.drop_row(r),
            }
        }
        self.c.db.commit(tx).await.unwrap();
        let to_before = "s3://example-backup/a".to_owned();
        let from = BackupView { name: "b".into(), to: to_before, time: at, ..BackupView::default() };
        crate::backup::hold(&self.c.db, &from).await.unwrap();
        let dead = vec![];
        self.root(ClusterRequest::Release { reason: "they are off".into(), dead }).await;
        self.to = to;
        // Whatever it said before: somebody has to look now, and nothing new comes there.
        let now = self.c.db.world.now();
        let old = self.rows().into_iter().find(|r| r.number == 1).unwrap();
        assert!(old.closed && old.restored && !old.ended && !old.over && old.looked_at == 0, "{old:?}");
        assert_eq!(old.gone, row.gone.map(|_| now), "a person has the whole time again");
        assert!(self.rows().iter().any(|r| r.number > 1 && !r.closed));
    }
    fn known(&self) -> BTreeSet<String> {
        let old = self.rows().into_iter().find(|r| r.number == 1).expect("the old history");
        old.backups.into_iter().filter(|b| b.seen).map(|b| b.id).collect()
    }
}
/// The backup of the control plane is from the moment between the password and the first backup of the volume.
#[test]
fn a_restore_from_before_the_first_backup_keeps_the_password() {
    paused(async {
        for to in ["s3://example-backup/a", "s3://example-backup/b", "/mnt/backup"] {
            // The last one: nothing was there and it was over, and then its volume came back and went on.
            for (key_made, begun, ended) in
                [(false, false, false), (true, false, false), (true, true, false), (true, true, true)]
            {
                let mut h = Home::begun(68, DAILY).await.alone();
                let now = h.c.db.world.now();
                let none = HistoryRow { backups: vec![], last: None, run: None, testing: None, ..h.row() };
                let old = HistoryRow { key_made, begun, ended, gone: ended.then_some(1), ..none };
                assert_eq!(old.number, 1);
                h.restored(&old, now, to).await;
                h.days(30).await;
                let row = h.rows().into_iter().find(|r| r.key == old.key);
                if to.ends_with("/a") {
                    // It was found, new ones came, and it went like every old one.
                    assert!(row.is_none() && h.there(1).is_empty(), "{to} {begun} {ended}: {row:?}");
                    assert!(
                        h.number_one.iter().any(|r| r.0.closed && !r.0.backups.is_empty()),
                        "it was found"
                    );
                } else {
                    assert!(
                        row.is_some_and(|r| r.key_made) && h.there(1).len() == 1,
                        "{to} {begun} {ended}: its password is gone"
                    );
                    let said = histories::look(&h.c.db.view(), &h.volume).said().0.to_owned();
                    assert!(said.contains("in s3://example-backup/a than is known here"), "{said}");
                }
            }
        }
    });
}
/// Whatever the restored store knew: every backup in the place can be read afterwards.
#[test]
fn after_a_restore_to_any_moment_every_backup_can_be_read() {
    for seed in 100..140 {
        paused(async move {
            let h = Home::new(seed).await;
            h.saved("s3://example-backup/a").await;
            h.w.apply(&with(DAILY)).await;
            h.w.ready(120, "Volume/uploads").await;
            let mut h = h.alone();
            h.note();
            while h.place.0.values().next().is_none_or(|l| l.len() < 3) {
                h.half_hour().await;
            }
            let mut dice = fastrand::Rng::with_seed(seed);
            let (row, at) = h.number_one[dice.usize(..h.number_one.len())].clone();
            let there = h.there(1).clone();
            let same = dice.u8(..3) > 0;
            h.restored(&row, at, if same { "s3://example-backup/a" } else { "s3://example-backup/b" }).await;
            h.days(2).await;
            let old = h.rows().into_iter().find(|r| r.number == 1).expect("its row");
            assert!(old.key == row.key && old.key_made, "{old:?}");
            assert_eq!(*h.there(1), there, "and nothing was taken away");
            if same {
                assert_eq!(h.known(), there, "{old:?}");
            }
            // Later they go in the ordinary way, and the check in `half_hour` sees that the password goes last.
            h.days(30).await;
            assert_eq!(h.there(1).is_empty(), same);
            assert_eq!(h.rows().iter().any(|r| r.number == 1), !same, "{:?}", h.rows());
        });
    }
}
/// Nobody has to sign when the backups of a deleted volume go. So a clock must not bring that about.
#[test]
fn a_clock_that_jumps_does_not_take_the_backups_of_a_deleted_volume() {
    paused(async {
        let h = Home::begun(70, DAILY).await;
        let volume = h.w.object("Volume/uploads").id;
        h.w.apply("kind: Config\nname: x\nspec: {empty: true}\n").await;
        sleep_ms(30_000).await;
        h.yes().await;
        h.w.until(300, "it goes", || current(&h.w.core().db.view(), &volume).unwrap().gone.is_some()).await;
        h.w.fine();
        let mut h = h.alone();
        h.days(1).await;
        sleep_ms(400 * D).await;
        h.days(3).await;
        assert_eq!(h.there(1).len(), 1, "a year has passed for the clock, and three days for people");
        h.days(3).await;
        assert!(h.there(1).is_empty() && h.rows().is_empty(), "{:?}", h.rows());
    });
}
/// The runbook wants a new place after a restore. The old one is still read, and nothing more.
/// The machines from before were only cut off. They go on, make backups and take old ones away.
#[test]
fn the_installation_from_before_is_alive_and_still_writes() {
    paused(async {
        let mut h = Home::begun(74, DAILY).await.alone();
        h.days(2).await;
        let none = HistoryRow { backups: vec![], last: None, run: None, testing: None, ..h.row() };
        let now = h.c.db.world.now();
        h.before = "s3://example-backup/a";
        h.restored(&none, now, "s3://example-backup/b").await;
        // The disk is lost, so there are no new ones yet.
        h.bad = true;
        let mut theirs = vec![];
        for day in 0..60 {
            if day == 30 {
                // `kermanich backup forget-old`
                h.before = "";
            }
            let at = h.c.db.world.now() / 1000 * 1000;
            let id = Value::text(format!("theirs {day}")).digest().repeat(2);
            h.place.made(&h.volume.clone(), 1, Found { id: id.clone(), at, files: 7, bytes: 7000 });
            theirs.push((id, at));
            if theirs.len() > 5 {
                let old = theirs.remove(0).0;
                h.there(1).remove(&old);
            }
            let there = h.there(1).clone();
            h.days(1).await;
            assert_eq!(*h.there(1), there, "day {day}: only they change what lies there");
            let old = h.rows().into_iter().find(|r| r.number == 1).unwrap();
            assert!(old.key_made && !old.ended && !old.over, "day {day}: {old:?}");
            if day == 20 {
                // Whoever answers reads of which moment the files are, also those that came after the restore.
                let (answers, text) = histories::look(&h.c.db.view(), &h.volume).ways("Volume/uploads", true);
                let moment = |ms: u64| jiff::Timestamp::from_millisecond(ms as i64).unwrap().to_string();
                let mut last = theirs.iter().rev().take(2).map(|t| format!("from-backup@{}", moment(t.1)));
                let one =
                    last.find(|a| answers.contains(a)).unwrap_or_else(|| panic!("{answers:?} {theirs:?}"));
                let said = format!("`{one}` makes it with the files of its backup of that moment (7 files");
                assert!(text.contains(&said) && text.contains("was written later is lost"), "{text}");
                h.bad = false;
            }
        }
    });
}
#[test]
fn after_a_restore_the_old_place_is_looked_at_and_left_alone() {
    paused(async {
        // Before and after somebody has set up the new place.
        for to in ["s3://example-backup/a", "s3://example-backup/b"] {
            let mut h = Home::begun(73, DAILY).await.alone();
            h.days(2).await;
            let (there, now) = (h.there(1).clone(), h.c.db.world.now());
            let moments = |r: &HistoryRow| r.backups.iter().map(|b| b.at / 1000).collect::<Vec<_>>();
            let before = moments(&h.row());
            let none = HistoryRow { backups: vec![], last: None, run: None, testing: None, ..h.row() };
            h.before = "s3://example-backup/a";
            h.restored(&none, now, to).await;
            h.days(30).await;
            assert_eq!((h.known(), h.there(1).clone()), (there.clone(), there), "{to}");
            let old = h.rows().into_iter().find(|r| r.number == 1).unwrap();
            assert!(old.key_made && !old.restored && !old.ended, "{old:?}");
            assert_eq!(moments(&old), before, "what a person has written into `from` still means the same");
            let said = histories::look(&h.c.db.view(), &h.volume).said().0.to_owned();
            assert!(!said.contains("than is known here"), "somebody has looked: {said}");
        }
    });
}
/// The same backup was restored a second time, and both times the next history got the same number.
#[test]
fn a_number_that_somebody_else_has_is_passed_over() {
    paused(async {
        let h = Home::new(75).await;
        h.saved("s3://example-backup/a").await;
        h.w.apply(&with(DAILY)).await;
        h.w.ready(120, "Volume/uploads").await;
        sleep_ms(60_000).await;
        h.saved("s3://example-backup/a").await;
        sleep_ms(30_000).await;
        let c = h.chore().await.unwrap();
        assert_eq!((&c.what, c.number), (&ChoreKind::Begin, 1));
        let there = Err("the password does not open the repository".into());
        let d = ChoreDone { volume: c.volume, number: 1, there, id: c.id, found: vec![], taken: true };
        h.root(ClusterRequest::BackupChoreDone(d)).await.unwrap();
        for _ in 0..4 {
            sleep_ms(60_000).await;
            h.saved("s3://example-backup/a").await;
            if let Some(c) = h.chore().await {
                assert_eq!((&c.what, c.number), (&ChoreKind::Begin, 2));
                h.done(&c, Ok(BTreeSet::new())).await;
                break;
            }
        }
        assert!(h.row().number == 2 && h.row().begun, "{:?}", h.row());
        // Nobody touches the other one, however long it takes.
        let mut h = h.alone();
        let one = |h: &Alone| h.rows().into_iter().find(|r| r.number == 1).expect("its password stays");
        let looked = one(&h).looked_at;
        h.days(30).await;
        let old = one(&h);
        assert!(old.taken && old.key_made && !old.begun && old.looked_at == looked, "{old:?}");
        assert!(!h.there(2).is_empty(), "and backups are made");
        let said = histories::look(&h.c.db.view(), &h.volume).said().0.to_owned();
        assert!(!said.contains("than is known here"), "{said}");
    });
}
/// The new machine often gets the name of the dead one. Then the password has to come to the new one.
#[test]
fn work_never_goes_to_a_dead_machine_of_the_same_name() {
    paused(async {
        let h = Home::begun(74, DAILY).await;
        let db = &h.w.core().db;
        let me = db.view().rows::<MachineRow>("").into_iter().find(|m| m.name == "n1").unwrap();
        let mut tx = db.tx("test");
        let gone = nodes::Dead {
            boot: String::new(),
            by: "root".into(),
            reason: "it burnt".into(),
            at: tx.now,
            off: false,
        };
        // Its ID is older, so it is found first.
        let node = Id::from_parts(1, 1);
        tx.put(MachineRow { rev: 0, node: node.clone(), dead: Some(gone), key: None, ..me.clone() });
        db.commit(tx).await.unwrap();
        assert_eq!(db.view().rows::<MachineRow>("")[0].node, node, "(control)");
        sleep_ms(25 * H).await;
        assert_eq!(h.chore().await.unwrap().node, me.node);
    });
}
/// The restored store does not say where the backups went. An empty place proves nothing then.
#[test]
fn an_empty_place_that_was_only_a_guess_keeps_the_password() {
    paused(async {
        let mut h = Home::begun(72, DAILY).await.alone();
        let now = h.c.db.world.now();
        let none = HistoryRow { backups: vec![], last: None, run: None, testing: None, ..h.row() };
        h.restored(&HistoryRow { place: String::new(), ..none }, now, "s3://example-backup/a").await;
        h.there(1).clear();
        h.days(30).await;
        let row = h.rows().into_iter().find(|r| r.number == 1);
        assert!(row.is_some_and(|r| r.key_made && r.guessed), "{:?}", h.rows());
    });
}
/// Perhaps only the network was at fault when it was asked for the first time.
#[test]
fn a_backup_that_could_not_be_read_is_asked_for_again() {
    paused(async {
        let mut h = Home::begun(71, DAILY).await.alone();
        let id = "ee".repeat(32);
        h.there(1).insert(id.clone());
        h.days(2).await;
        let row = h.rows().remove(0);
        assert!(row.strange == 1 && row.foreign.contains(&id) && !h.known().contains(&id), "{row:?}");
        let at = h.c.db.world.now();
        h.place.1.insert(id.clone(), Found { id: id.clone(), at, files: 100, bytes: 100_000 });
        h.days(2).await;
        assert!(h.known().contains(&id) && h.rows().remove(0).strange == 0, "{:?}", h.rows());
    });
}
/// A machine that slept answers for a chore that was given up long ago.
#[test]
fn a_late_answer_does_not_end_the_work_of_another_member() {
    paused(async {
        let h = Home::begun(69, DAILY).await;
        let id = h.row().backups[0].id.clone();
        let node = h.w.nodes[0].0.id.clone();
        let what = ChoreKind::Tidy { snapshots: BTreeSet::from([id.clone()]) };
        let find = || {
            let (v, o) = (h.w.core().db.view(), h.w.object("Volume/uploads"));
            let at = h.row().backups[0].at / 1000;
            histories::find(&v, &o.namespace, "/shop", "Volume/uploads", at).map(drop)
        };
        assert_eq!(find(), Ok(()));
        let mut tx = h.w.core().db.tx("test");
        let now = tx.now;
        let doing = histories::Doing {
            id: Some(Id::fresh()),
            read: BTreeSet::new(),
            node,
            since: now,
            until: now + 12 * H,
            what,
        };
        tx.put(HistoryRow { chore: Some(doing.clone()), ..h.row() });
        h.w.core().db.commit(tx).await.unwrap();
        assert!(find().is_err(), "nothing begins with one that is being taken away");
        // The answer to a `Look` from before, with and without a name.
        for late in [Some(Id::fresh()), None] {
            let there = Ok(BTreeSet::from([id.clone()]));
            let d =
                ChoreDone { volume: h.row().volume, number: 1, there, id: late, found: vec![], taken: false };
            h.root(ClusterRequest::BackupChoreDone(d)).await.unwrap();
            assert_eq!(h.row().chore.as_ref(), Some(&doing), "the other member still takes old ones away");
        }
    });
}

/// Somebody sets up another place, first on one member and then on the next.
#[test]
fn after_a_move_it_goes_on_in_the_new_place() {
    paused(async {
        let mut h = Home::begun(66, DAILY).await.alone();
        let (a, b) = ("s3://example-backup/a", "s3://example-backup/b");
        h.days(3).await;
        let old = h.there(1).clone();
        for i in 0..48 {
            h.to = if i % 2 == 0 { b } else { a };
            h.half_hour().await;
        }
        assert_eq!(h.row().number, 1, "the lead went to and fro, and nothing began anew");
        h.to = b;
        h.days(2).await;
        let r = h.row();
        assert!(r.number == 2 && r.place == b && r.left == 0 && r.every == Some(D), "{r:?}");
        assert!(!h.there(2).is_empty(), "new ones come");
        assert_eq!(histories::there(&h.c.db.view(), a), ["/x/Volume/uploads"], "the old ones can come back");
        // They are never touched there, and their password stays with them.
        h.days(12).await;
        assert!(h.there(1).is_superset(&old));
        assert!(h.rows().iter().any(|r| r.number == 1 && r.key_made && !r.over), "{:?}", h.rows());
    });
}
#[test]
fn a_volume_without_new_backups_stays_where_they_are() {
    paused(async {
        let h = Home::begun(67, DAILY).await;
        h.w.apply("kind: Volume\nname: uploads\nspec: {size: 1Gi}\n").await;
        sleep_ms(30_000).await;
        let mut h = h.alone();
        h.to = "s3://example-backup/b";
        h.days(20).await;
        assert!(h.row().number == 1 && !h.row().closed && h.row().backups.len() == 1, "{:?}", h.row());
    });
}

#[test]
fn backups_outlive_their_volume() {
    paused(async {
        let h = Home::begun(9, DAILY).await;
        let volume = h.w.object("Volume/uploads").id;
        h.w.apply("kind: Config\nname: x\nspec: {empty: true}\n").await;
        sleep_ms(30_000).await;
        h.yes().await;
        h.w.until(300, "it goes", || current(&h.w.core().db.view(), &volume).unwrap().gone.is_some()).await;
        h.w.fine();
        let mut h = h.alone();
        h.there(1).insert("strange".into());
        h.days(9).await;
        assert_eq!((h.there(1).len(), h.runs.len()), (2, 0), "it did not go, and none came");
        h.days(3).await;
        // One that the core does not know stays, and so does the password that opens it.
        assert_eq!(h.there(1).iter().collect::<Vec<_>>(), ["strange"]);
        assert!(h.row().strange == 1 && h.row().backups.is_empty());
        let ends = |h: &Alone| h.chores.iter().filter(|c| **c == ChoreKind::End).count();
        assert_eq!(ends(&h), 0);
        h.there(1).clear();
        // The password goes only when the rest is gone and the server for backups knows it.
        h.open = "end";
        h.days(2).await;
        assert!(ends(&h) > 1 && h.row().trouble.contains("did not take the note"), "{:?}", h.row());
        h.open = "late";
        h.days(1).await;
        assert!(!h.row().ended && h.row().begun && h.row().strange == 1, "{:?}", h.row());
        h.there(1).clear();
        h.open = "";
        h.days(1).await;
        assert_eq!(h.rows(), []);
    });
}

/// The last word about its repository was said, and the volume is there after all.
#[test]
fn a_volume_that_comes_back_gets_a_new_repository() {
    paused(async {
        let mut h = Home::begun(67, DAILY).await.alone();
        h.days(2).await;
        h.there(1).clear();
        let mut tx = h.c.db.tx("test");
        tx.put(HistoryRow { ended: true, backups: vec![], last: None, testing: None, ..h.row() });
        h.c.db.commit(tx).await.unwrap();
        h.chores.clear();
        h.days(2).await;
        let row = h.row();
        assert!(!row.ended && row.begun && !row.backups.is_empty(), "{row:?}");
        assert!(h.chores.iter().any(|c| matches!(c, ChoreKind::Begin)), "{:?}", h.chores);
    });
}

#[test]
fn what_is_refused_and_what_a_smaller_number_needs() {
    paused(async {
        let h = Home::new(10).await;
        let why = async |yaml: &str| {
            format!("{:?}", h.w.core().apply(&super::cluster::files(yaml), "targets/dev").await.err())
        };
        let said = why(&with(DAILY)).await;
        assert!(said.contains("needs a place first") && said.contains("kermanich backup setup"), "{said}");
        h.saved("/mnt/backup").await;
        let said = why(&with(DAILY)).await;
        assert!(said.contains("needs a bucket"), "{said}");
        h.saved("s3://example-backup/a").await;
        for (rule, reason) in [
            ("{every: 30m, keep: 1d}", "is less than 1h"),
            ("{every: 2d, keep: 1d}", "is less than `every`"),
            ("{every: 1h, keep: 365d}", "1000 are the most"),
        ] {
            let said = why(&with(rule)).await;
            assert!(said.contains(reason), "{reason}: {said}");
        }
        let nobody = ClusterRequest::BackupChore { member: "n1".into(), before: String::new() };
        let f = h.w.core().ask(Request::Cluster(nobody)).await.unwrap_err();
        assert_eq!(f.code, "NotAllowed");
    });
}

#[test]
fn every_disk_of_a_stateful_service_has_a_history() {
    paused(async {
        let mut h = Home::new(41).await;
        h.saved("s3://example-backup/a").await;
        let db = |backup: &str| {
            let about = format!("  copies: 2\n  volumes: {{data: {{size: 1Gi, mount: /data{backup}}}}}\n");
            program("StatefulService", "db", "db", &about)
        };
        h.w.apply(&db(", backup: {every: 12h, keep: 20d}")).await;
        h.w.ready(120, "StatefulService/db").await;
        sleep_ms(60_000).await;
        let rows = h.rows();
        assert_eq!(rows.len(), 2, "{rows:?}");
        assert!(rows.iter().all(|r| r.every == Some(12 * H) && r.keep == 20 * D), "{rows:?}");
        for _ in 0..4 {
            h.member().await;
            sleep_ms(60_000).await;
        }
        assert!(h.rows().iter().all(|r| r.backups.len() == 1), "{:?}", h.rows());
        // Taking the lines away makes no new ones, and takes no old ones away.
        h.w.apply(&db("")).await;
        sleep_ms(3 * D).await;
        h.member().await;
        assert!(h.rows().iter().all(|r| r.every.is_none() && r.backups.len() == 1), "{:?}", h.rows());
    });
}

/// `Volume/uploads` with a good backup, and the text that names it.
async fn one(seed: u64, machines: u8) -> (Home, String) {
    let h = Home::begun_on(seed, machines, DAILY).await;
    sleep_ms(30_000).await;
    let o = h.w.object("Volume/uploads");
    let Some(Value::List(l)) = o.status.get("backups") else { panic!("{:?}", o.status) };
    assert_eq!(l.len(), 1);
    let from = format!("Volume/uploads@backup/{}", l[0].as_text().unwrap());
    (h, from)
}
fn again(from: &str, size: &str) -> String {
    format!("---\nkind: Volume\nname: again\nspec: {{size: {size}, from: \"{from}\"}}\n")
}
impl Home {
    fn brought(&self) -> Vec<(Id, kermanich_proto::backup::BackupSource)> {
        self.w.nodes.iter().flat_map(|n| n.0.see(|s| s.brought.clone())).collect()
    }
    fn volume(&self, label: &str) -> VolumeRow {
        self.w.core().db.view().row(self.w.object(label).id.as_str()).unwrap()
    }
    /// Machines that may read the backups of others.
    fn readers(&self) -> usize {
        let p = crate::courier::placements(&self.w.core().db.view());
        assert!(p.backups.iter().all(|b| b.place == "s3://example-backup/a"), "{:?}", p.backups);
        p.backups.iter().filter(|b| b.rights == kermanich_proto::backup::Rights::Read).count()
    }
}

#[test]
fn a_person_sees_why_a_backup_does_not_come() {
    paused(async {
        let (h, from) = one(57, 2).await;
        h.set(|s| s.cannot.push("go on"));
        h.w.apply(&(with(DAILY) + &again(&from, "2Gi"))).await;
        sleep_ms(60_000).await;
        let r = h.volume("Volume/again");
        let node = &h.w.nodes.iter().find(|n| n.0.id == r.node).unwrap().0;
        let says = || h.w.object("Volume/again").condition("Ready").unwrap().text.clone();
        let filling = async |revision: u64, waits: &str| {
            node.say(kermanich_proto::node::FromNode::Filling {
                volume: r.volume.clone(),
                revision,
                waits: waits.into(),
            });
            sleep_ms(30_000).await;
        };
        assert!(says().starts_with("the files of backup"), "{}", says());
        filling(r.order, "the place is away").await;
        assert!(says().contains("the place is away"), "{}", says());
        filling(r.order, "").await;
        assert!(says().starts_with("the files of backup"), "{}", says());
        // Of an order that is over, or of a volume that has its files.
        filling(r.order + 1, "an old word").await;
        let old = h.volume("Volume/uploads");
        node.say(kermanich_proto::node::FromNode::Filling {
            volume: old.volume.clone(),
            revision: old.order,
            waits: "x".into(),
        });
        sleep_ms(30_000).await;
        assert!(says().starts_with("the files of backup"), "{}", says());
        assert_eq!(h.volume("Volume/uploads"), old);
        h.w.fine();
    });
}

#[test]
fn a_new_volume_begins_with_a_backup_or_not_at_all() {
    paused(async {
        let (h, from) = one(50, 2).await;
        let first = h.row();
        h.set(|s| s.cannot.push("bring"));
        let files = |size: &str| with(DAILY) + &again(&from, size);
        h.w.apply(&files("2Gi")).await;
        sleep_ms(2 * H).await;
        let r = h.volume("Volume/again");
        assert!(r.want.backup().is_some() && r.state.is_some_and(|s| s.1 == VolumeIs::Failed), "{r:?}");
        assert!(!h.w.object("Volume/again").is_ready());
        assert_eq!((h.brought(), h.readers()), (vec![], 1));
        // The place answers again. Another size in between does not make it an empty one.
        h.set(|s| s.cannot.clear());
        h.w.apply(&files("3Gi")).await;
        h.w.ready(300, "Volume/again").await;
        let r = h.volume("Volume/again");
        let b = h.brought();
        assert_eq!(b.len(), 1, "{b:?}");
        assert_eq!((&b[0].0, &b[0].1.volume, b[0].1.number), (&r.volume, &first.volume, 1));
        assert_eq!((&b[0].1.snapshot, &b[0].1.key), (&first.backups[0].id, &first.key));
        // It has its files now: nobody needs the key any more, and nobody brings them once more.
        assert!(
            r.want.backup().is_none() && matches!(r.want, VolumeWant::Exists { first: false, .. }),
            "{r:?}"
        );
        assert_eq!(h.readers(), 0);
        h.w.apply(&files("4Gi")).await;
        h.w.ready(300, "Volume/again").await;
        assert_eq!(h.brought().len(), 1);
        h.w.fine();
    });
}

#[test]
fn a_backup_comes_back_when_its_volume_is_gone() {
    paused(async {
        let (h, from) = one(51, 2).await;
        let old = h.w.object("Volume/uploads").id;
        h.w.apply(&(with(DAILY) + "  keepAfterDelete: 1h\n")).await;
        sleep_ms(5_000).await;
        // Less time to undo a delete is a loss too.
        h.yes().await;
        sleep_ms(5_000).await;
        h.w.apply("kind: Config\nname: x\nspec: {empty: true}\n").await;
        sleep_ms(30_000).await;
        h.yes().await;
        h.w.until(300, "it goes", || current(&h.w.core().db.view(), &old).unwrap().gone.is_some()).await;
        // Its disk is in the trash for an hour, and that is newer than any backup.
        let anew = again(&from, "1Gi").replace("name: again", "name: uploads");
        let e = h.w.core().apply(&super::cluster::files(&anew), "targets/dev").await.unwrap_err();
        assert!(format!("{e:?}").contains("Nothing is written over a volume"), "{e:?}");
        let v = || h.w.core().db.view();
        sleep_ms(2 * H).await;
        h.yes().await;
        h.w.until(300, "its disk is gone", || v().row::<VolumeRow>(old.as_str()).is_none()).await;
        // Under its old name, because there is no other one with it any more.
        h.w.apply(&anew).await;
        h.w.ready(300, "Volume/uploads").await;
        let b = h.brought();
        assert!(b.len() == 1 && b[0].1.volume == old && b[0].0 != old, "{b:?}");
        h.w.fine();
    });
}

#[test]
fn what_cannot_come_back_is_said_before_anything_is_made() {
    paused(async {
        let (h, from) = one(52, 2).await;
        let why = async |yaml: String| {
            format!("{:?}", h.w.core().apply(&super::cluster::files(&yaml), "targets/dev").await.err())
        };
        let time = from.strip_prefix("Volume/uploads@backup/").unwrap();
        for (from, reason) in [
            ("Volume/uploads@backup/2020-01-01T00:00:00Z".into(), format!("The newest are {time}")),
            (format!("Volume/none@backup/{time}"), "has no backups".into()),
            ("Volume/uploads@backup/yesterday".into(), "is not like".into()),
        ] {
            let said = why(with(DAILY) + &again(&from, "2Gi")).await;
            assert!(said.contains(&reason), "{reason}: {said}");
        }
        let said = why(format!("{}  from: \"{from}\"\n", with(DAILY))).await;
        assert!(said.contains("Nothing is written over a volume"), "{said}");
        // Larger than the new disk.
        let c = h.w.core().api.c.clone();
        let mut tx = c.db.tx("core");
        let mut r = h.row();
        assert_eq!(r.backups[0].disk, 1 << 30);
        (r.backups[0].bytes, r.backups[0].disk) = (3 << 30, 3 << 30);
        tx.put(r);
        c.db.commit(tx).await.unwrap();
        let said = why(with(DAILY) + &again(&from, "2Gi")).await;
        assert!(said.contains("`size` is smaller"), "{said}");
        // So do many that are empty.
        let mut tx = c.db.tx("core");
        let mut r = h.row();
        let bytes = std::mem::replace(&mut r.backups[0].bytes, 1);
        r.backups[0].files = 1_000_000;
        tx.put(r);
        c.db.commit(tx).await.unwrap();
        let said = why(with(DAILY) + &again(&from, "2Gi")).await;
        assert!(said.contains("`size` is smaller"), "{said}");
        let mut tx = c.db.tx("core");
        let mut r = h.row();
        (r.backups[0].bytes, r.backups[0].files) = (bytes, 100);
        tx.put(r);
        c.db.commit(tx).await.unwrap();
        // Files with holes in them had room on a small disk, and have it again.
        let mut tx = c.db.tx("core");
        let mut r = h.row();
        r.backups[0].disk = 1 << 30;
        tx.put(r);
        c.db.commit(tx).await.unwrap();
        h.w.apply(&(with(DAILY) + &again(&from, "2Gi"))).await;
        h.w.ready(300, "Volume/again").await;
        h.w.fine();
    });
}

/// restic holds the list of all files in memory. A machine that has too little for it is not even asked.
#[test]
fn many_files_come_back_where_there_is_memory_for_them() {
    paused(async {
        let (h, from) = one(59, 2).await;
        let files = async |n: u64| {
            let c = &h.w.core().api.c;
            let mut tx = c.db.tx("core");
            let mut r = h.row();
            (r.backups[0].files, r.backups[0].disk) = (n, 1 << 30);
            tx.put(r);
            c.db.commit(tx).await.unwrap();
        };
        // Each of the two has 8 GiB, and seven are taken.
        let hungry = |copies: u32| {
            let s = program("Service", "hungry", "h", &format!("  copies: {copies}\n"));
            with(DAILY) + &s.replace("memory: 100Mi", "memory: 7Gi")
        };
        h.w.apply(&hungry(2)).await;
        h.w.ready(300, "Service/hungry").await;
        files(9_000_000).await;
        let all = hungry(2) + &again(&from, "1Gi");
        let e = h.w.core().apply(&super::cluster::files(&all), "targets/dev").await.unwrap_err();
        let e = format!("{e:?}");
        assert!(e.contains("9000000 files") && e.contains("8.4 GiB") && e.contains("larger machine"), "{e}");
        files(3_000_000).await;
        h.w.apply(&all).await;
        sleep_ms(120_000).await;
        let says = h.w.object("Volume/again").condition("Ready").unwrap().text.clone();
        assert!(says.contains("3000000 files") && says.contains("2.9 GiB of free memory"), "{says}");
        assert!(h.brought().is_empty());
        h.w.apply(&(hungry(1) + &again(&from, "1Gi"))).await;
        h.w.ready(600, "Volume/again").await;
        let taken =
            h.w.core()
                .db
                .view()
                .rows::<crate::db::CopyRow>("")
                .into_iter()
                .find(|c| !c.is_over())
                .unwrap()
                .node;
        assert_ne!(h.volume("Volume/again").node, taken, "the one with the memory");
        h.w.fine();
    });
}

#[test]
fn an_image_begins_with_the_backup_of_a_local_disk() {
    paused(async {
        let s = super::ceph::Shop::service(53, 3).await;
        s.w.nodes.iter().for_each(|n| n.0.state.lock().unwrap().files = 100);
        let mut h = Home { w: s.w, place: Place::default(), chores: vec![] };
        h.saved("s3://example-backup/a").await;
        let disk = |more: &str| super::ceph::with("", &format!("---\n{}{more}", with(DAILY)));
        h.w.apply(&disk("")).await;
        h.w.ready(120, "Volume/uploads").await;
        for _ in 0..3 {
            sleep_ms(60_000).await;
            h.member().await;
        }
        sleep_ms(30_000).await;
        let o = h.w.object("Volume/uploads");
        let Some(Value::List(l)) = o.status.get("backups") else { panic!("{:?}", o.status) };
        let from = format!("Volume/uploads@backup/{}", l[0].as_text().unwrap());
        h.set(|s| s.cannot.push("bring"));
        let image = |size: &str| disk(&again(&from, size).replace("{size", "{class: ceph, size"));
        h.w.apply(&image("2Gi")).await;
        sleep_ms(H).await;
        assert!(!h.w.object("Volume/again").is_ready() && h.brought().is_empty());
        let id = h.w.object("Volume/again").id;
        assert!(!s.storage.lock().unwrap().images.contains_key(&id), "no empty one");
        h.set(|s| s.cannot.clear());
        h.w.apply(&image("3Gi")).await;
        h.w.ready(600, "Volume/again").await;
        let b = h.brought();
        assert!(b.len() == 1 && b[0].0 == id && b[0].1.volume == o.id, "{b:?}");
        assert!(h.volume("Volume/again").want.backup().is_none() && h.readers() == 0);
        h.w.fine();
    });
}

/// The open question about lost data: its ID, the answers and the text.
fn lost(h: &Home) -> Option<(String, Vec<String>, String)> {
    let ops = h.w.core().db.view().rows::<crate::db::OpRow>("");
    ops.into_iter().find_map(|o| match o.kind {
        crate::db::OpKind::Question { code, question, answer: None, answers } if code == "DataMissing" => {
            Some((o.id, answers, question))
        }
        _ => None,
    })
}
impl Home {
    async fn answer(&self, choice: &str) -> Result<(), Fault> {
        let question = lost(self).expect("a question").0;
        self.w.core().ask(Request::Answer { question, choice: choice.into() }).await.map(drop)
    }
    fn node_of(&self, label: &str) -> usize {
        let node = self.volume(label).node;
        self.w.nodes.iter().position(|n| n.0.id == node).unwrap()
    }
    async fn burns(&mut self, i: usize) {
        self.w.power_off(i);
        self.w.until(90, "lost", || self.w.state(i) == crate::nodes::NodeState::Lost).await;
        let name = format!("n{}", i + 1);
        let dead = ClusterRequest::ConfirmDead { name, boot: "b".into(), reason: "burnt".into() };
        self.w.ask(dead).await.unwrap();
    }
    fn lose_disks(&self, i: usize) {
        self.w.nodes[i].0.state.lock().unwrap().lose_disks();
    }
    /// The decision that its order carries, and whether it names a backup.
    fn decision(&self, label: &str) -> (Option<Id>, bool) {
        let want = self.volume(label).want;
        let backup = want.backup().is_some();
        match want {
            VolumeWant::Exists { anew, .. } | VolumeWant::Image { anew, .. } => (anew, backup),
            x => panic!("{x:?}"),
        }
    }
}
/// The way of a person whose machine has burnt: one answer, and the same volume is there with its files.
#[test]
fn a_lost_disk_comes_back_from_its_backup_on_another_machine() {
    paused(async {
        let (mut h, from) = one(55, 3).await;
        let old = h.volume("Volume/uploads");
        let kept = h.row().backups[0].clone();
        h.burns(h.node_of("Volume/uploads")).await;
        h.w.until(7200, "a question", || lost(&h).is_some()).await;
        let (_, answers, text) = lost(&h).unwrap();
        let moment = from.split_once("backup/").unwrap().1;
        assert_eq!(answers, ["look-again", &format!("from-backup@{moment}"), "create-empty"]);
        assert!(text.contains("100 files") && text.contains(&format!("`from: {from}`")), "{text}");
        // Not one of a moment that nobody has seen.
        let f = h.answer("from-backup@2020-01-01T00:00:00Z").await.unwrap_err();
        assert!(f.code == "BadAnswer" && f.text.contains(moment), "{f:?}");
        assert!(h.answer("from-backup@yesterday").await.is_err());
        h.answer("from-backup").await.unwrap();
        h.w.ready(300, "Volume/uploads").await;
        let new = h.volume("Volume/uploads");
        assert!(new.volume == old.volume && new.node != old.node, "{new:?}");
        let b = h.brought();
        assert!(b.len() == 1 && b[0].0 == old.volume && b[0].1.snapshot == kept.id, "{b:?}");
        assert!(lost(&h).is_none() && h.readers() == 0);
        // Its next backups go on in the same history.
        assert_eq!((h.row().number, h.decision("Volume/uploads").1), (1, false));
        h.w.fine();
    });
}
/// A machine lives and its disk died. The files need some time, and much can happen meanwhile.
#[test]
fn a_disk_that_comes_back_from_its_backup_is_never_an_empty_one() {
    paused(async {
        let (mut h, _) = one(56, 2).await;
        let i = h.node_of("Volume/uploads");
        h.set(|s| s.cannot.push("bring"));
        h.lose_disks(i);
        h.w.until(600, "a question", || lost(&h).is_some()).await;
        h.answer("from-backup").await.unwrap();
        h.w.until(600, "it is tried", || h.decision("Volume/uploads").1).await;
        let one = h.decision("Volume/uploads");
        // Another size comes in between, the core and the machine begin again. It stays the same decision.
        h.w.apply(&with(DAILY).replace("1Gi", "2Gi")).await;
        sleep_ms(60_000).await;
        h.w.start();
        h.w.power_off(i);
        sleep_ms(10_000).await;
        h.w.power_on(i);
        sleep_ms(120_000).await;
        assert_eq!(h.decision("Volume/uploads"), one);
        assert!(lost(&h).is_none() && h.brought().is_empty(), "not a question at once: {:?}", lost(&h));
        // After half an hour a person is asked whether there is another way. It goes on trying.
        h.w.until(3600, "a question", || lost(&h).is_some()).await;
        let (_, answers, text) = lost(&h).unwrap();
        assert!(
            answers.len() == 3 && text.contains("do not come: ") && text.contains("goes on trying"),
            "{text}"
        );
        h.answer("look-again").await.unwrap();
        sleep_ms(60_000).await;
        assert!(lost(&h).is_none() && h.decision("Volume/uploads") == one);
        h.set(|s| s.cannot.clear());
        h.w.ready(600, "Volume/uploads").await;
        assert_eq!(h.brought().len(), 1);
        // The next loss needs the next answer, and the old order brings nothing back.
        h.lose_disks(i);
        h.w.until(600, "a question", || lost(&h).is_some()).await;
        sleep_ms(H).await;
        assert_eq!((h.brought().len(), h.w.object("Volume/uploads").is_ready()), (1, false));
        // This time an empty one has to do, after the backup did not come.
        h.set(|s| s.cannot.push("bring"));
        h.answer("from-backup").await.unwrap();
        sleep_ms(H).await;
        h.answer("create-empty").await.unwrap();
        h.w.ready(600, "Volume/uploads").await;
        assert_eq!((h.brought().len(), h.decision("Volume/uploads").1), (1, false));
        h.w.fine();
    });
}
/// A person took the empty one, and then wants the backup after all. Nothing is put over what was written since.
#[test]
fn after_an_empty_disk_the_backup_comes_as_a_new_volume() {
    paused(async {
        let (h, from) = one(59, 2).await;
        h.lose_disks(h.node_of("Volume/uploads"));
        h.w.until(600, "a question", || lost(&h).is_some()).await;
        assert!(lost(&h).unwrap().2.contains("After `create-empty` nothing is put over the new disk"));
        h.answer("create-empty").await.unwrap();
        h.w.ready(600, "Volume/uploads").await;
        assert!(lost(&h).is_none() && h.brought().is_empty());
        h.w.apply(&(with(DAILY) + &again(&from, "2Gi"))).await;
        h.w.ready(600, "Volume/again").await;
        let b = h.brought();
        assert!(b.len() == 1 && b[0].0 == h.w.object("Volume/again").id, "{b:?}");
        h.w.fine();
    });
}
/// What cannot come back is not offered, and one that went in between is not replaced by an older one.
#[test]
fn only_a_backup_that_a_person_has_seen_comes_back() {
    paused(async {
        let (h, _) = one(60, 2).await;
        let db = h.w.core().db.clone();
        let change = async |f: &dyn Fn(&mut HistoryRow)| {
            let mut tx = db.tx("test");
            let mut r = h.row();
            f(&mut r);
            tx.put(r);
            db.commit(tx).await.unwrap();
        };
        change(&|r| (r.broken, r.untested) = (true, "2 files are different".into())).await;
        h.lose_disks(h.node_of("Volume/uploads"));
        h.w.until(600, "a question", || lost(&h).is_some()).await;
        let (_, answers, text) = lost(&h).unwrap();
        assert_eq!(answers, ["look-again", "create-empty"]);
        assert!(
            text.contains("2 files are different") && text.contains("`from: Volume/uploads@backup/"),
            "{text}"
        );
        assert!(h.answer("from-backup").await.is_err());
        // The same question gets the answer that is possible now. Nobody has to say `look-again` for that.
        let id = lost(&h).unwrap().0;
        change(&|r| r.broken = false).await;
        h.w.until(600, "a question", || lost(&h).is_some_and(|q| q.1.len() == 3)).await;
        let (same, _, text) = lost(&h).unwrap();
        assert!(same == id && text.contains("makes it with the files of its backup"), "{text}");
        // An older one is there. The one of the question goes before the answer is carried out.
        change(&|r| {
            let mut older = r.backups[0].clone();
            (older.id, older.at) = ("b".repeat(64), older.at - D);
            r.backups.insert(0, older);
        })
        .await;
        let newest = h.row().backups[1].clone();
        let choice = lost(&h).unwrap().1[1].clone();
        change(&|r| (r.backups[1].seen, r.backups[1].lost) = (false, true)).await;
        h.answer(&choice).await.unwrap();
        h.w.until(600, "it asks again", || {
            lost(&h).is_some_and(|q| q.1.iter().any(|a| a.starts_with("from-backup") && *a != choice))
        })
        .await;
        assert!(h.brought().is_empty(), "{:?}", h.brought());
        let older = lost(&h).unwrap().1[1].clone();
        h.answer(&older).await.unwrap();
        h.w.ready(600, "Volume/uploads").await;
        let b = h.brought();
        assert!(b.len() == 1 && b[0].1.snapshot == "b".repeat(64) && newest.id != b[0].1.snapshot, "{b:?}");
        h.w.fine();
    });
}

/// An image is taken out of its pool. Its files come into a new one, also when its machine dies before they are there.
#[test]
fn a_lost_image_comes_back_from_its_backup() {
    paused(async {
        let s = super::ceph::Shop::service(61, 3).await;
        s.w.nodes.iter().for_each(|n| n.0.state.lock().unwrap().files = 100);
        let (storage, w) = (s.storage.clone(), s.w);
        let mut h = Home { w, place: Place::default(), chores: vec![] };
        h.saved("s3://example-backup/a").await;
        let disk = |size: &str| {
            let one = with(DAILY).replace("size: 1Gi", &format!("size: {size}\n  class: ceph"));
            super::ceph::with("", &format!("---\n{one}"))
        };
        h.w.apply(&disk("1Gi")).await;
        h.w.ready(120, "Volume/uploads").await;
        for _ in 0..3 {
            sleep_ms(60_000).await;
            h.member().await;
        }
        h.set(|s| s.cannot.push("bring"));
        let id = h.w.object("Volume/uploads").id;
        storage.lock().unwrap().images.remove(&id);
        // Its machine has to look, and does it for a new order.
        h.w.apply(&disk("2Gi")).await;
        h.w.until(600, "a question", || lost(&h).is_some()).await;
        assert_eq!(lost(&h).unwrap().1.len(), 3);
        h.answer("from-backup").await.unwrap();
        h.w.until(600, "it is tried", || h.decision("Volume/uploads").1).await;
        let one = h.decision("Volume/uploads");
        h.w.until(3600, "a question", || lost(&h).is_some()).await;
        assert!(lost(&h).unwrap().2.contains("do not come: "));
        // It fails, so the image was not found, and a new answer counts.
        h.answer("from-backup").await.unwrap();
        h.w.until(600, "the new answer", || h.decision("Volume/uploads").0 != one.0).await;
        let i = h.node_of("Volume/uploads");
        h.burns(i).await;
        h.set(|s| s.cannot.clear());
        h.w.ready(900, "Volume/uploads").await;
        assert!(h.node_of("Volume/uploads") != i);
        let b = h.brought();
        assert!(b.len() == 1 && b[0].0 == id && !h.decision("Volume/uploads").1, "{b:?}");
        h.w.fine();
    });
}
/// Both copies of a program with numbers are lost. `replace` would begin with empty disks.
#[test]
fn numbered_copies_come_back_from_their_backups() {
    paused(async {
        let mut h = Home::with(62, 7).await;
        h.saved("s3://example-backup/a").await;
        let about =
            "  copies: 2\n  volumes: {data: {size: 1Gi, mount: /data, backup: {every: 12h, keep: 20d}}}\n";
        h.w.apply(&program("StatefulService", "db", "db", about)).await;
        h.w.ready(120, "StatefulService/db").await;
        for _ in 0..4 {
            sleep_ms(60_000).await;
            h.member().await;
        }
        let (rows, on) = (h.rows(), h.w.on("StatefulService/db"));
        assert!(rows.len() == 2 && rows.iter().all(|r| r.backups.iter().any(|b| b.seen)), "{rows:?}");
        for i in on.iter().copied().collect::<BTreeSet<_>>() {
            h.burns(i).await;
        }
        for _ in &on {
            h.w.until(7200, "a question", || lost(&h).is_some()).await;
            let (_, answers, text) = lost(&h).unwrap();
            assert!(
                answers.len() == 2 && text.contains("replace") && !text.contains("create-empty"),
                "{text}"
            );
            h.answer("from-backup").await.unwrap();
        }
        h.w.ready(900, "StatefulService/db").await;
        assert!(h.w.on("StatefulService/db").iter().all(|n| !on.contains(n)));
        let (b, volumes) = (h.brought(), rows.iter().map(|r| r.volume.clone()).collect::<BTreeSet<_>>());
        assert_eq!(b.into_iter().map(|b| b.0).collect::<BTreeSet<_>>(), volumes, "the same numbers");
        h.w.fine();
    });
}

/// The namespace /x/shop with this ID. Without one there is no such namespace.
fn shop(id: Option<&Id>, yaml: &str) -> Tree {
    let mut files = super::cluster::files("kind: Config\nname: web\nspec: {empty: true}\n");
    if let Some(id) = id {
        files.insert("targets/dev/shop/namespace.yaml".into(), format!("name: shop\nid: {id}\n").into());
        files.insert("targets/dev/shop/all.yaml".into(), yaml.into());
    }
    files
}
/// The same for snapshots, while the disk still lies in the trash and after that, and for the values of a `Secret`.
#[test]
fn a_new_namespace_with_an_old_name_has_no_snapshot_and_no_secret_of_it() {
    paused(async {
        let h = Home::new(58).await;
        let v = || h.w.core().db.view();
        let apply =
            async |id: Option<&Id>, yaml: &str| h.w.core().apply(&shop(id, yaml), "targets/dev").await;
        let ids = [Id::fresh(), Id::fresh()];
        let secret = "---\nkind: Secret\nname: s\nspec: {source: {generate: {keys: {k: {password: 20}}}}}\n";
        let disk = format!("{DISK}  keepAfterDelete: 1h\n  snapshots: {{every: 1h, keep: 1d}}\n{secret}");
        apply(Some(&ids[0]), &disk).await.unwrap();
        let ready = |id: &Id, l: &str| v().named(id, l).is_some_and(|o| o.is_ready());
        let all = |id: &Id| ready(id, "Volume/uploads") && ready(id, "Secret/s");
        h.w.until(300, "both", || all(&ids[0])).await;
        let object = v().named(&ids[0], "Volume/uploads").unwrap();
        let r: VolumeRow = v().row(object.id.as_str()).unwrap();
        let taken = h.w.m.world.now() / 1000;
        let node = &h.w.nodes.iter().find(|n| n.0.id == r.node).unwrap().0;
        node.say(kermanich_proto::node::FromNode::Volume(VolumeState {
            volume: r.volume.clone(),
            revision: r.order,
            state: VolumeIs::Ready,
            text: String::new(),
            encrypted: Some(true),
            snapshots: Some(vec![taken]),
            trim: None,
            closed: None,
            copies: None,
        }));
        sleep_ms(5_000).await;
        let from = format!("Volume/uploads@{}", crate::builtin::cron::rfc3339(taken * 1000));
        let new = again(&from, "2Gi");
        let refs = |id: &Id| {
            let o = v().named(id, "Secret/s").unwrap();
            h.w.m
                .courier
                .there
                .lock()
                .unwrap()
                .iter()
                .filter(|r| r.secret == o.id)
                .cloned()
                .collect::<Vec<_>>()
        };
        let old = refs(&ids[0]);
        assert_eq!(old.len(), 1);
        // The namespace itself may do it, or this test would show nothing.
        let own = load(&shop(Some(&ids[0]), &(disk.clone() + &new)), "targets/dev").unwrap();
        h.w.core().planner.plan(&own, &super::from("targets/dev")).await.unwrap();

        let refused = async |id: &Id, when: &str| {
            let e = format!("{:?}", apply(Some(id), &new).await.expect_err(when));
            assert!(e.contains("there is no Volume/uploads with a disk here"), "{when}: {e}");
        };
        let e = format!("{:?}", apply(Some(&ids[1]), &new).await.unwrap_err());
        assert!(e.contains("exists already with another ID"), "{e}");
        apply(None, "").await.unwrap();
        refused(&ids[1], "nobody has signed the delete yet").await;
        apply(Some(&ids[1]), secret).await.unwrap();
        sleep_ms(30_000).await;
        h.yes().await;
        sleep_ms(60_000).await;
        assert!(v().object(&object.id).is_some(), "its disk is in the trash");
        refused(&ids[1], "in the trash").await;
        h.w.until(60, "a value of its own", || ready(&ids[1], "Secret/s")).await;
        let mine = refs(&ids[1]);
        assert!(mine.len() == 1 && mine != old, "{mine:?} {old:?}");
        sleep_ms(2 * H).await;
        h.yes().await;
        h.w.until(300, "the old one goes", || v().namespace(&ids[0]).is_none()).await;
        assert!(!h.w.m.courier.there.lock().unwrap().contains(&old[0]), "and its value with it");
        apply(None, "").await.unwrap();
        sleep_ms(30_000).await;
        h.yes().await;
        h.w.until(300, "the new one goes", || v().namespace(&ids[1]).is_none()).await;
        refused(&ids[0], "the old ID").await;
        h.w.fine();
    });
}

/// Whoever makes a namespace again under an old name gets nothing of what was in the old one, until an owner of the
/// installation says so. Also not with the old ID, which stands in the files.
#[test]
fn a_new_namespace_with_an_old_name_reads_nothing() {
    paused(async {
        let mut h = Home::new(56).await;
        h.saved("s3://example-backup/a").await;
        let v = || h.w.core().db.view();
        let ids = [Id::fresh(), Id::fresh()];
        let apply =
            async |id: Option<&Id>, yaml: &str| h.w.core().apply(&shop(id, yaml), "targets/dev").await;
        apply(Some(&ids[0]), &(with(DAILY) + "  keepAfterDelete: 1h\n")).await.unwrap();
        let disk = |id: &Id, label: &str| v().named(id, label).filter(|o| o.is_ready());
        h.w.until(300, "a disk", || disk(&ids[0], "Volume/uploads").is_some()).await;
        for _ in 0..3 {
            sleep_ms(60_000).await;
            h.member().await;
        }
        let v = || h.w.core().db.view();
        let apply =
            async |id: Option<&Id>, yaml: &str| h.w.core().apply(&shop(id, yaml), "targets/dev").await;
        let disk = |id: &Id, label: &str| v().named(id, label).filter(|o| o.is_ready());
        let kept = h.rows()[0].clone();
        assert_eq!((kept.name.as_str(), kept.backups.len()), ("/x/shop/Volume/uploads", 1));
        let time = crate::builtin::cron::rfc3339(kept.backups[0].at / 1000 * 1000);
        let from = format!("Volume/uploads@backup/{time}");

        apply(None, "").await.unwrap();
        sleep_ms(30_000).await;
        h.yes().await;
        // Its disk is in the trash for an hour, and `undelete` needs the namespace.
        sleep_ms(2 * H).await;
        assert!(v().namespace(&ids[0]).is_some());
        h.yes().await;
        h.w.until(300, "the namespace goes", || v().namespace(&ids[0]).is_none()).await;
        assert_eq!(h.rows().len(), 1, "its backups stay");
        let adopt = async |seen: Option<Adoption>| {
            let (namespace, reason) = ("/x/shop".into(), "it is ours".into());
            match h.root(ClusterRequest::AdoptBackups { namespace, old: None, reason, seen }).await {
                Ok(ClusterReply::Adoption(a)) => Ok(*a),
                Ok(x) => panic!("{x:?}"),
                Err(e) => Err(e.code),
            }
        };
        assert_eq!(adopt(None).await, Err("NotFound".into()), "nobody has the name");
        // Others take the name. Their plan says that there is something, and not what.
        let new = again(&from, "2Gi").replace("size: 2Gi", "size: 2Gi, keepAfterDelete: 1h");
        for id in [&ids[1], &ids[0]] {
            let e = format!("{:?}", apply(Some(id), &new).await.unwrap_err());
            assert!(e.contains("earlier namespace /x/shop") && !e.contains("newest"), "{e}");
            apply(Some(id), "kind: Config\nname: x\nspec: {empty: true}\n").await.unwrap();
            sleep_ms(60_000).await;
            let e = format!("{:?}", apply(Some(id), &new).await.unwrap_err());
            assert!(e.contains("kermanich backup adopt /x/shop"), "{e}");
            if id == &ids[1] {
                apply(None, "").await.unwrap();
                sleep_ms(30_000).await;
                h.yes().await;
                h.w.until(300, "it goes again", || v().namespace(id).is_none()).await;
            }
        }
        let a = adopt(None).await.unwrap();
        assert_eq!((&a.old, &a.new, a.backups, a.bytes), (&ids[0], &ids[0], 1, kept.backups[0].bytes));
        assert_eq!((a.oldest, a.newest, a.volumes.len()), (kept.backups[0].at, kept.backups[0].at, 1));
        assert!(a.made > 0 && a.made < a.newest && a.newest < a.deleted && a.deleted < a.new_made, "{a:?}");
        assert!(apply(Some(&ids[0]), &new).await.is_err(), "to look at it gives nothing");
        let other = Adoption { backups: 0, ..a.clone() };
        assert_eq!(adopt(Some(other)).await, Err("PlanChanged".into()));
        assert!(apply(Some(&ids[0]), &new).await.is_err(), "that was not what the person has seen");
        assert_eq!(adopt(Some(a.clone())).await, Ok(a));
        apply(Some(&ids[0]), &new).await.unwrap();
        h.w.until(300, "its files are back", || disk(&ids[0], "Volume/again").is_some()).await;
        assert_eq!(h.brought()[0].1.volume, kept.volume);
        assert_eq!(adopt(None).await, Err("NotFound".into()), "there is nothing else to give");
        // It was given to this namespace, and not to the one that has the name after it.
        apply(None, "").await.unwrap();
        for wait in [30_000, 2 * H] {
            sleep_ms(wait).await;
            h.yes().await;
        }
        h.w.until(300, "the heir goes", || v().namespace(&ids[0]).is_none()).await;
        for id in [&ids[0], &ids[1]] {
            let e = format!("{:?}", apply(Some(id), &new).await.unwrap_err());
            assert!(e.contains("earlier namespace /x/shop") && !e.contains("newest"), "{e}");
        }
        h.w.fine();
    });
}
