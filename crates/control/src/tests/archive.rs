//! The audit log in files: three members that lose power between any two steps, and changing leaders.
use super::{START, paused};
use crate::{
    archive::{Archive, Limits, trim},
    db::{Db, WriteError},
    world::World,
};
use kermanich_model::{Id, Object, State, Value};
use kermanich_store::{
    Batch, Change, Commit, CommitError, Condition, Entry, Keeper, Key, MemoryStore, Snapshot, Step, Store,
    Table, TooOld, Write,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::mpsc;

const DAY: u64 = 86_400_000;

struct Folder(PathBuf);
impl Folder {
    fn new(name: &str) -> Folder {
        let p = std::env::temp_dir().join(format!("kermanich-{name}-{}", Id::fresh()));
        std::fs::create_dir_all(&p).unwrap();
        Folder(p)
    }
}
impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// What a member has applied.
#[derive(Clone, Default)]
struct Picture {
    revision: u64,
    data: BTreeMap<Key, Entry>,
}
impl Picture {
    fn apply(&mut self, s: &Step) {
        self.revision = s.revision;
        for w in s.writes.iter() {
            match w {
                Write::Put(k, v) => {
                    let e = Entry { revision: s.revision, value: v[..].into() };
                    self.data.insert(k.clone(), e);
                }
                Write::Delete(k) => _ = self.data.remove(k),
            }
        }
    }
    fn audit(&self) -> BTreeSet<String> {
        self.data.keys().filter(|k| k.table == "audit").map(|k| k.key.clone()).collect()
    }
}
impl Snapshot for Picture {
    fn revision(&self) -> u64 {
        self.revision
    }
    fn get(&self, table: Table, key: &str) -> Option<Entry> {
        // Written by the release that this test is of.
        if (table, key) == ("_raft", "format") {
            return Some(Entry {
                revision: 0,
                value: kermanich_proto::version::FORMAT.to_le_bytes()[..].into(),
            });
        }
        self.data.get(&Key::new(table, key)).cloned()
    }
    fn scan(&self, table: Table, prefix: &str, after: Option<&str>, limit: usize) -> Vec<(String, Entry)> {
        let from = Key::new(table, after.unwrap_or("").max(prefix));
        let all = self.data.range(from..).take_while(|(k, _)| k.table == table && k.key.starts_with(prefix));
        let all = all.filter(|(k, _)| after.is_none_or(|a| k.key.as_str() > a));
        all.take(limit).map(|(k, e)| (k.key.clone(), e.clone())).collect()
    }
}

struct Member {
    folder: PathBuf,
    archive: Arc<Archive>,
    now: Picture,
    /// Where a power cut takes it back to.
    safe: Picture,
    /// Entries that it has ever had safely. They must stay on this machine.
    seen: BTreeSet<String>,
}
struct Inner {
    members: Vec<Member>,
    log: Vec<Step>,
    leader: usize,
    /// Without the look before each change.
    careless: bool,
}
#[derive(Clone)]
struct Cluster(Arc<Mutex<Inner>>);

fn limits() -> Limits {
    Limits { table_days: 2, table_entries: 40, ..Limits::default() }
}
impl Inner {
    fn open(&mut self, i: usize) {
        let m = &mut self.members[i];
        m.archive = Archive::open(&m.folder, limits()).unwrap();
        // One step in six fails from now on.
        *m.archive.cut.lock().unwrap() = Some(Box::new(|_| fastrand::u8(..6) == 0));
    }
    fn power_cut(&mut self, i: usize) {
        self.members[i].now = self.members[i].safe.clone();
        self.open(i);
    }
    /// Applies what is confirmed. `false`: the member failed, and starts again.
    fn follow(&mut self, i: usize, until: u64) -> bool {
        while let Some(s) =
            self.log.get(self.members[i].now.revision as usize).filter(|s| s.revision <= until)
        {
            let (s, m) = (s.clone(), &mut self.members[i]);
            if !self.careless && m.archive.before(&m.now, std::slice::from_ref(&s)).is_err() {
                self.power_cut(i);
                return false;
            }
            m.now.apply(&s);
            if fastrand::u8(..4) == 0 {
                m.safe = m.now.clone();
                m.seen.extend(m.now.audit());
            }
        }
        true
    }
    /// A member that was away for long gets everything from another one.
    fn replace(&mut self, i: usize, from: usize) {
        let new = self.members[from].now.clone();
        if new.revision <= self.members[i].now.revision {
            return;
        }
        let m = &mut self.members[i];
        if !self.careless && m.archive.replaced(&m.now, &new).is_err() {
            return self.power_cut(i);
        }
        (m.now, m.safe) = (new.clone(), new);
        m.seen.extend(m.now.audit());
    }
    /// The first entry that a machine had and has no more.
    fn lost(&self) -> Option<String> {
        self.members.iter().enumerate().find_map(|(i, m)| {
            let files = Archive::open(&m.folder, limits()).unwrap().all_keys();
            let (now, safe) = (m.now.audit(), m.safe.audit());
            let there = |k: &&String| files.contains(*k) || (now.contains(*k) && safe.contains(*k));
            m.seen.iter().find(|k| !there(k)).map(|k| format!("member {i} has lost {k}"))
        })
    }
}
impl Store for Cluster {
    fn commit(&self, b: Batch) -> Commit<'_> {
        Box::pin(async move {
            let mut c = self.0.lock().unwrap();
            let (leader, end) = (c.leader, c.log.len() as u64);
            if !c.follow(leader, end) {
                return Err(CommitError::NotLeader { leader: None });
            }
            for x in &b.conditions {
                let (k, want) = match x {
                    Condition::Is(k, r) => (k, Some(*r)),
                    Condition::Absent(k) => (k, None),
                };
                let found = c.members[leader].now.data.get(k).map(|e| e.revision);
                if found != want {
                    return Err(CommitError::Conflict { key: k.clone(), found });
                }
            }
            c.log.push(Step { revision: end + 1, writes: b.writes.into() });
            match c.follow(leader, end + 1) {
                true => Ok(end + 1),
                false => Err(CommitError::Unclear("the leader has failed".into())),
            }
        })
    }
    fn snapshot(&self) -> Arc<dyn Snapshot> {
        let c = self.0.lock().unwrap();
        Arc::new(c.members[c.leader].now.clone())
    }
    fn watch(&self, _: u64) -> Result<mpsc::Receiver<Change>, TooOld> {
        Ok(mpsc::channel(1).1)
    }
}

/// Returns the first loss, and how many entries were removed from the table.
async fn life(seed: u64, careless: bool) -> (Option<String>, u64) {
    fastrand::seed(seed);
    let root = Folder::new("archive");
    let member = |i: usize| {
        let folder = root.0.join(i.to_string());
        let archive = Archive::open(&folder, limits()).unwrap();
        Member { folder, archive, now: Picture::default(), safe: Picture::default(), seen: BTreeSet::new() }
    };
    let members = (0..3).map(member).collect();
    let c = Cluster(Arc::new(Mutex::new(Inner { members, log: vec![], leader: 0, careless })));
    (0..3).for_each(|i| c.0.lock().unwrap().open(i));
    let (world, mut gone) = (World::simulated(START, seed), 0);
    for step in 0..400 {
        let i = fastrand::usize(..3);
        match fastrand::u8(..20) {
            0..=8 => {
                let db = Db::new(Arc::new(c.clone()), world.clone());
                let mut tx = db.tx("alice");
                tx.audit(None, &format!("thing {step}"), Value::Null);
                let _ = db.commit(tx).await;
            }
            9..=10 => tokio::time::advance(Duration::from_millis(fastrand::u64(..DAY / 2))).await,
            11..=12 => {
                let mut c = c.0.lock().unwrap();
                let end = fastrand::u64(..=c.log.len() as u64);
                c.follow(i, end);
            }
            13..=14 => {
                let mut c = c.0.lock().unwrap();
                let m = &c.members[i];
                let r = m.archive.export(&m.now).and_then(|_| m.archive.clean(&m.now, world.now()));
                if r.is_err() {
                    c.power_cut(i);
                }
            }
            15 => c.0.lock().unwrap().power_cut(i),
            16 => {
                // Whoever leads next has everything that is confirmed.
                let mut c = c.0.lock().unwrap();
                let end = c.log.len() as u64;
                if c.follow(i, end) {
                    c.leader = i;
                }
            }
            17 => {
                let mut c = c.0.lock().unwrap();
                let leader = c.leader;
                c.replace(i, leader);
            }
            _ => {
                let db = Db::new(Arc::new(c.clone()), world.clone());
                let a = {
                    let c = c.0.lock().unwrap();
                    c.members[c.leader].archive.clone()
                };
                // Sometimes it believes what is not true. Nothing may depend on that.
                let has = |_| fastrand::bool();
                match trim(&db, &a, has).await {
                    Ok(n) => gone += n,
                    Err(WriteError::Unclear(_) | WriteError::NotLeader(_)) => {}
                    Err(e) => panic!("{e:?}"),
                }
            }
        }
        if let Some(l) = c.0.lock().unwrap().lost() {
            return (Some(format!("seed {seed}, step {step}: {l}")), gone);
        }
    }
    (None, gone)
}
#[test]
fn no_machine_loses_an_entry_that_it_had() {
    let first = std::env::var("SEED").ok().and_then(|s| s.parse().ok());
    let seeds = first.map_or(0..150, |s| s..s + 1);
    let mut gone = 0;
    for seed in seeds.clone() {
        let (lost, n) = paused(life(seed, false));
        assert_eq!(lost, None);
        gone += n;
    }
    assert!(first.is_some() || gone > 1000, "hardly anything was removed: {gone}");
    println!("seeds {seeds:?}: {gone} entries left the table");
}
/// The test above would see it.
#[test]
fn without_the_look_before_a_change_entries_are_lost() {
    assert!((0..50).any(|seed| paused(life(seed, true)).0.is_some()));
}

fn thing(name: &str) -> Object {
    Object {
        id: Id::fresh(),
        kind: "Config".into(),
        definition: "core/Config@1.0.0".into(),
        namespace: Id::fresh(),
        name: name.into(),
        owner: None,
        origin: Default::default(),
        spec: Value::Null,
        spec_version: 1,
        status: Value::Null,
        engine_state: Value::Null,
        state: State::Wanted,
        conditions: vec![],
        revision: 0,
        created: 0,
    }
}
#[test]
fn history_reads_on_in_the_files() {
    paused(async {
        let (root, store) =
            (Folder::new("history"), MemoryStore::of_format(kermanich_proto::version::FORMAT));
        let db = Db::new(Arc::new(store.clone()), World::simulated(START, 1));
        let a = Archive::open(&root.0, limits()).unwrap();
        let (x, y) = (thing("x"), thing("y"));
        for i in 0..300 {
            let mut tx = db.tx("alice");
            let hidden = Value::Decimal("0.10".into());
            let detail = if i % 5 == 0 { hidden } else { Value::map([("n", i64::from(i).into())]) };
            tx.audit(Some(if i % 3 == 0 { &x } else { &y }), "changed", detail);
            db.commit(tx).await.unwrap();
            tokio::time::advance(Duration::from_secs(3600)).await;
        }
        let v = db.view();
        assert_eq!(a.export(&*store.snapshot()).unwrap(), 12);
        let all = v.activity(u64::MAX, 1000);
        assert_eq!(all.len(), 300);
        let middle = all[40].at;
        let ask = |v: &crate::db::View, limit| {
            let before = a.activity(v, middle, limit);
            (a.history(v, &x.id, limit), a.activity(v, u64::MAX, limit), before)
        };
        let limits = [1, 7, 60, 99, 250, 1000];
        let old: Vec<_> = limits.iter().map(|l| ask(&v, *l)).collect();
        // The files have the same entries as the table, and nothing is shown twice.
        assert_eq!(old[5].0, v.history(&x.id, 1000));

        // Members of the release before may still run, and they would remove what is in no file.
        let before = Db::new(Arc::new(MemoryStore::default()), World::simulated(START, 1));
        let mut tx = before.tx("alice");
        (0..3).for_each(|_| tx.audit(Some(&x), "changed", Value::Null));
        before.commit(tx).await.unwrap();
        tokio::time::advance(Duration::from_secs(200 * 86_400)).await;
        assert_eq!(trim(&before, &a, |_| true).await.unwrap(), 0);
        let gone = trim(&db, &a, |_| true).await.unwrap() as usize;
        let v = db.view();
        let told = |e: &kermanich_proto::client::AuditEntry| e.who == "core";
        let left = v.audit().iter().filter(|e| !told(e)).count();
        assert!(gone + left == 300 && left < 60 && v.audit().len() > left, "{gone} gone, {left} left");
        for (l, old) in limits.iter().zip(old) {
            let (h, _, before) = ask(&v, *l);
            assert_eq!((h, before), (old.0, old.2), "limit {l}");
        }
        let mut now = a.activity(&v, u64::MAX, 1000);
        now.retain(|e| !told(e));
        assert_eq!(now, all);
    });
}
#[test]
fn a_damaged_file_counts_for_nothing() {
    paused(async {
        let (root, store) = (Folder::new("damaged"), MemoryStore::default());
        let db = Db::new(Arc::new(store.clone()), World::simulated(START, 1));
        for _ in 0..100 {
            let mut tx = db.tx("alice");
            tx.audit(None, "changed", Value::Null);
            db.commit(tx).await.unwrap();
            tokio::time::advance(Duration::from_secs(3600)).await;
        }
        let a = Archive::open(&root.0, limits()).unwrap();
        a.export(&*store.snapshot()).unwrap();
        let mut files: Vec<_> = std::fs::read_dir(&root.0).unwrap().map(|e| e.unwrap().path()).collect();
        files.sort();
        let mut b = std::fs::read(&files[0]).unwrap();
        b[70] ^= 1;
        std::fs::write(&files[0], b).unwrap();
        let a = Archive::open(&root.0, limits()).unwrap();
        let s = store.snapshot();
        let day: Vec<_> = s.scan("audit", "", None, 5);
        let gone = day.iter().map(|(k, _)| Write::Delete(Key::new("audit", k.clone()))).collect();
        a.before(&*s, &[Step { revision: 1000, writes: gone }]).unwrap();
        let there = Archive::open(&root.0, limits()).unwrap().all_keys();
        assert!(day.iter().all(|(k, _)| there.contains(k)));
        // Where nothing can be written, nothing may go.
        std::fs::remove_dir_all(&root.0).unwrap();
        std::fs::write(&root.0, b"").unwrap();
        let a = Archive::open(&root.0.join("x"), limits());
        assert!(a.is_err());
        std::fs::remove_file(&root.0).unwrap();
    });
}
