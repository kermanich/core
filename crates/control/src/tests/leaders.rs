//! Three members with their real stores and elections, in one program. The network between them fails at the very
//! message that carries a write, and another one leads.
use super::*;
use crate::people::GrantRow;
use kermanich_proto::{tls::PublicKey, version::Program};
use kermanich_store::{
    Confirmed, DiskStore, Options, Place, Start,
    net::{Answer, Ask, Envelope, Wires},
};
use std::time::{Duration, Instant};

/// Who gets the role. The record is known by this name.
const WHO: &str = "ann-of-the-shop";

/// What happens to the leader with the record that has the role.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Cut {
    /// It reaches nobody.
    Before,
    /// One of the two others gets it, and the leader does not hear of that.
    AfterOne,
    /// Both get it, and the leader does not hear of that.
    AfterBoth,
    /// Nothing fails, and a person gives the lead to another member meanwhile.
    HandedOver,
}
#[derive(Default)]
struct Net {
    stores: Mutex<Vec<DiskStore>>,
    /// Who is to be cut off, how, and who has got the record.
    armed: Mutex<Option<(usize, Cut, BTreeSet<usize>)>>,
    /// Nothing gets to this one or away from it.
    off: Mutex<Option<usize>>,
}
struct Wire {
    net: Arc<Net>,
    me: usize,
}
fn key(i: usize) -> PublicKey {
    PublicKey([i as u8 + 1; 32])
}
impl Net {
    /// Whether this message arrives, and whether its answer does.
    fn passes(&self, from: usize, to: usize, what: &Ask) -> (bool, bool) {
        let mut off = self.off.lock().unwrap();
        let mut armed = self.armed.lock().unwrap();
        // Others write too: the clock, and what looks after the machines.
        let writes = matches!(what, Ask::Append { records, .. }
            if records.windows(WHO.len()).any(|w| w == WHO.as_bytes()));
        if let Some((who, cut, got)) = armed.as_mut()
            && *who == from
            && (writes || !got.is_empty())
        {
            let most = match cut {
                Cut::Before => 0,
                Cut::AfterOne => 1,
                Cut::AfterBoth => 2,
                Cut::HandedOver => return (true, true),
            };
            let arrives = writes && got.len() < most && got.insert(to);
            if got.len() == most {
                *off = Some(from);
                *armed = None;
            }
            return (arrives, false);
        }
        let there = off.is_none_or(|o| o != from && o != to);
        (there, there)
    }
}
impl Wires for Wire {
    fn ask<'a>(
        &'a self,
        to: &'a Place,
        what: Envelope,
    ) -> kermanich_proto::BoxFuture<'a, std::io::Result<Answer>> {
        Box::pin(async move {
            let to: usize = to.address.parse().unwrap();
            let store = self.net.stores.lock().unwrap().get(to).cloned();
            let store = store.ok_or(std::io::ErrorKind::ConnectionRefused)?;
            let (arrives, back) = self.net.passes(self.me, to, &what.ask);
            if !arrives {
                return std::future::pending().await;
            }
            let a = store.answer(&key(self.me), what).await;
            match back && self.net.off.lock().unwrap().is_none_or(|o| o != self.me && o != to) {
                true => Ok(a),
                false => std::future::pending().await,
            }
        })
    }
}
/// The store as whoever leads in this term writes to it.
struct InTerm(DiskStore, u64);
impl Store for InTerm {
    fn commit(&self, b: Batch) -> Commit<'_> {
        self.0.commit(Batch { term: Some(self.1), ..b })
    }
    fn snapshot(&self) -> Arc<dyn Snapshot> {
        self.0.snapshot()
    }
    fn confirmed(&self) -> Confirmed<'_> {
        self.0.confirmed()
    }
    fn watch(&self, from: u64) -> Result<mpsc::Receiver<kermanich_store::Change>, TooOld> {
        self.0.watch(from)
    }
}

pub struct Three {
    dir: std::path::PathBuf,
    net: Arc<Net>,
}
impl Drop for Three {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}
async fn until(what: &str, mut yes: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(60);
    while !yes() {
        assert!(Instant::now() < end, "it takes too long: {what}");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}
impl Three {
    async fn new() -> Three {
        let dir = std::env::temp_dir().join(format!("kermanich-three-{}", Id::fresh()));
        let t = Three { dir, net: Arc::default() };
        for i in 0..3 {
            let place = Place { name: format!("m{i}"), address: i.to_string(), key: key(i) };
            let mut o = Options::default();
            o.start = if i == 0 { Start::Alone } else { Start::Join { friends: vec![key(0)] } };
            o.place = place.clone();
            o.wires = Some(Arc::new(Wire { net: t.net.clone(), me: i }));
            let s = DiskStore::open(&t.dir.join(i.to_string()), o).await.unwrap();
            t.net.stores.lock().unwrap().push(s.clone());
            if i > 0 {
                t.store(0).add_member(s.id(), place, &Program::this()).await.unwrap();
            }
        }
        let first = t.store(0);
        until("three that vote", || first.members().iter().filter(|m| m.voter).count() == 3).await;
        let to = kermanich_proto::version::FORMAT;
        let end = Instant::now() + Duration::from_secs(20);
        while let Err(e) = first.raise_format(to).await {
            assert!(Instant::now() < end, "{e}");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        t
    }
    fn store(&self, i: usize) -> DiskStore {
        self.net.stores.lock().unwrap()[i].clone()
    }
    /// Who leads, and in which term.
    fn leader(&self) -> Option<(usize, u64)> {
        let off = *self.net.off.lock().unwrap();
        let all = (0..3).filter(|i| Some(*i) != off);
        all.filter_map(|i| self.store(i).leading().borrow().me.map(|t| (i, t))).max_by_key(|l| l.1)
    }
    async fn next_leader(&self, after: u64) -> (usize, u64) {
        let end = Instant::now() + Duration::from_secs(60);
        loop {
            if let Some(l) = self.leader().filter(|l| l.1 > after) {
                return l;
            }
            if Instant::now() > end {
                let all: Vec<_> = (0..3).map(|i| self.store(i).leading().borrow().clone()).collect();
                let off = *self.net.off.lock().unwrap();
                let armed = self.net.armed.lock().unwrap().clone();
                panic!("no other leader after term {after}: {all:?}, off: {off:?}, armed: {armed:?}");
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }
    /// The program as it runs on the one who leads.
    fn core(&self, (i, term): (usize, u64)) -> Core {
        let disk: Arc<dyn Store> = Arc::new(InTerm(self.store(i), term));
        Machine { world: World::real(), disk: Some(disk), ..Machine::new(1) }.run()
    }
    /// Roles and shares, as this member has them.
    fn rights(&self, i: usize) -> (usize, usize) {
        let v = Db::new(Arc::new(self.store(i)), World::real()).view();
        (v.rows::<GrantRow>("").len(), v.rows::<crate::outside::ShareRow>("").len())
    }
}

/// `kermanich role grant … --keep` while the lead goes to another member. Nobody ever sees the role without the
/// shares, whoever heard a yes has both, and whoever heard anything else may ask again.
#[test]
fn a_role_and_the_shares_of_keep_survive_a_change_of_the_leader() {
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(4).enable_all().build().unwrap();
    rt.block_on(async {
        let mut found = BTreeMap::new();
        // The lead is given away before the record is written, at the same time, and after it.
        let given = [0, 100, 300, 1_000, 5_000].map(|after| (Cut::HandedOver, after));
        for (cut, after) in
            [Cut::Before, Cut::AfterOne, Cut::AfterBoth].map(|c| (c, 0)).into_iter().chain(given)
        {
            let t = Arc::new(Three::new().await);
            let old = t.leader().unwrap();
            let c = t.core(old);
            people::in_use(&c).await;
            // Everybody looks at what they have all the time.
            let (t2, stop) = (t.clone(), Arc::new(AtomicBool::new(false)));
            let stop2 = stop.clone();
            let looks = std::thread::spawn(move || {
                let mut seen = BTreeSet::new();
                while !stop2.load(Relaxed) {
                    seen.extend((0..3).map(|i| t2.rights(i)));
                    std::thread::sleep(Duration::from_millis(1));
                }
                seen
            });
            *t.net.armed.lock().unwrap() = Some((old.0, cut, BTreeSet::new()));
            let ask = people::as_root(&c, people::keep(WHO));
            // As in the program: it goes on to its end, whoever waits for it.
            let begin = Instant::now();
            let give = (cut == Cut::HandedOver).then(|| {
                let store = t.store(old.0);
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_micros(after)).await;
                    store.hand_over_to("m1").await
                })
            });
            let said = tokio::time::timeout(Duration::from_secs(20), ask).await.ok();
            println!("{cut:?}: answered after {:?}", begin.elapsed());
            if let Some(give) = give {
                let r = give.await.unwrap();
                println!("handed over after {:?}: {r:?}", begin.elapsed());
                assert!(r.is_ok(), "{r:?}");
            }
            println!(
                "{cut:?}: {}",
                said.as_ref().map_or("no answer".into(), |r| format!("{:?}", r.as_ref().err()))
            );
            let new = t.next_leader(old.1).await;
            assert_ne!(new.0, old.0, "{cut:?}: another member leads");
            drop(c);
            let yes = matches!(said, Some(Ok(_)));
            let c = t.core(new);
            c.db.confirmed().await;
            let has = t.rights(new.0);
            assert!([(0, 0), (1, 4)].contains(&has), "{cut:?}: {has:?}");
            assert!(!yes || has == (1, 4), "{cut:?}: a yes that was not true");
            found.insert(format!("{cut:?} {after}"), (yes, has));
            // Whoever heard no clear yes asks again, now the new leader.
            people::as_root(&c, people::keep(WHO)).await.unwrap();
            assert_eq!(t.rights(new.0), (1, 4), "{cut:?}");
            // The old one is back, and gives up what only it had.
            *t.net.off.lock().unwrap() = None;
            until("all have the same", || (0..3).all(|i| t.rights(i) == (1, 4))).await;
            stop.store(true, Relaxed);
            let seen = looks.join().unwrap();
            assert!(seen.is_subset(&BTreeSet::from([(0, 0), (1, 4)])), "{cut:?}: {seen:?}");
            drop(c);
            for i in 0..3 {
                t.store(i).close().await;
            }
            t.net.stores.lock().unwrap().clear();
        }
        println!("{found:?}");
        // The cuts are where they should be: the record that reached nobody is gone, the ones that somebody has stay.
        assert_eq!(found["Before 0"], (false, (0, 0)));
        assert_eq!(found["AfterOne 0"], (false, (1, 4)));
        assert_eq!(found["AfterBoth 0"], (false, (1, 4)));
    });
}
