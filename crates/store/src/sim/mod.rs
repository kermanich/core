//! Members, their disks and the network between them in one thread, with a clock that jumps and chance
//! from a seed. A failure prints the seed, and the same seed does the same again.
pub mod check;
mod cluster;
mod disk;

use openraft_rt::{AsyncRuntime, OptionalSend};
use openraft_rt_tokio::*;
use rand::SeedableRng;
use rand::rngs::SmallRng;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::convert::Infallible;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};
use std::time::Duration;

/// Adds a line to what happened when `TRACE` names a file. Two runs of a seed write the same.
fn trace(line: impl FnOnce() -> String) {
    use std::io::Write;
    static FILE: std::sync::LazyLock<Option<Mutex<std::fs::File>>> = std::sync::LazyLock::new(|| {
        Some(Mutex::new(std::fs::File::create(std::env::var_os("TRACE")?).expect("the file for the trace")))
    });
    if let Some(f) = &*FILE {
        let t = START.get().map_or(0, |s| s.elapsed().as_micros());
        let _ = writeln!(f.lock().unwrap(), "{t} {}", line());
    }
}
thread_local! {
    static SEEN: RefCell<BTreeMap<&'static str, u64>> = const { RefCell::new(BTreeMap::new()) };
}
thread_local! {
    static BURNS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}
fn burn_after_installs() {
    BURNS.set(true);
}
const TAKEN_OVER: &str = "a snapshot of another member taken over";
/// Counts that something happened. A run without faults in it proves nothing.
pub fn seen(what: &'static str) {
    SEEN.with_borrow_mut(|s| *s.entry(what).or_default() += 1);
    // Between this and the end of the old log is a short moment that chance alone rarely hits. openraft 0.10.2
    // has a known fault there (its commit 6185951e).
    if what == TAKEN_OVER && BURNS.get() && fastrand::f64() < 0.3 {
        disk::burn_this_one();
    }
}
pub fn all_seen() -> BTreeMap<&'static str, u64> {
    SEEN.take()
}

/// Mistakes that a test plants to show that they are noticed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flaw {
    /// The disk reports writes as flushed that are not.
    Lies,
    /// Reads do not ask a majority.
    StaleReads,
    /// A member with an empty disk comes back under its old number.
    OldIdentity,
    /// A commit is reported as soon as the leader has it on its own disk.
    BeforeMajority,
    /// Records count as safe before they are flushed.
    NoFlush,
    /// A vote is given before it is written down.
    VoteInMemory,
    /// The leader looks at conditions when it takes a batch in, and nobody when it is applied.
    EarlyConditions,
    /// The term of a batch is not compared.
    AnyTerm,
    /// A watcher misses one change in a hundred.
    WatchGap,
    /// A watcher goes on after the state of another member was taken over.
    WatchOverInstall,
    /// A view says a revision that is newer than what it shows.
    ViewAhead,
    /// The state may know records that the log has not flushed.
    StateBeforeLog,
    /// Who leads and has lost its vote leads on, as up to the release of 23 December 2026.
    LeadsWithoutVote,
    /// Takes a member out although another one is away and has not got the newest list, as up to the same release.
    RetiresBlindly,
}

/// Everything that runs on one machine.
#[derive(Default)]
pub struct Machine {
    /// How much longer this machine takes for a second, in 1/1000. Clocks of real machines differ far less.
    pub slow: std::sync::atomic::AtomicI64,
    frozen: AtomicBool,
    dead: AtomicBool,
    wakers: Mutex<BTreeMap<u64, Waker>>,
    tasks: AtomicU64,
}
impl Machine {
    fn wake(&self) {
        std::mem::take(&mut *self.wakers.lock().unwrap()).into_values().for_each(Waker::wake);
    }
    pub fn freeze(&self, yes: bool) {
        self.frozen.store(yes, Ordering::SeqCst);
        self.wake();
    }
    pub fn kill(&self) {
        self.dead.store(true, Ordering::SeqCst);
        self.wake();
    }
    /// Runs `f`; what it spawns belongs to this machine.
    pub fn run<T>(self: &Arc<Self>, f: impl FnOnce() -> T) -> T {
        let before = HERE.replace(Some(self.clone()));
        let r = f();
        HERE.set(before);
        r
    }
}
thread_local! {
    static HERE: RefCell<Option<Arc<Machine>>> = const { RefCell::new(None) };
    static START: std::cell::Cell<Option<tokio::time::Instant>> = const { std::cell::Cell::new(None) };
    static CHANCE: RefCell<SmallRng> = RefCell::new(SmallRng::seed_from_u64(0));
}

/// A task on a machine. It stands still while the machine is frozen, and vanishes with it.
pub struct On<T> {
    machine: Arc<Machine>,
    id: u64,
    task: Option<Pin<Box<T>>>,
}
impl<T: Future> Future for On<T> {
    type Output = T::Output;
    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<T::Output> {
        let m = self.machine.clone();
        if m.dead.load(Ordering::SeqCst) {
            self.task = None;
            return Poll::Pending;
        }
        // Also to be dropped at once when the machine dies.
        m.wakers.lock().unwrap().insert(self.id, cx.waker().clone());
        if m.frozen.load(Ordering::SeqCst) {
            return Poll::Pending;
        }
        let Some(task) = &mut self.task else { return Poll::Pending };
        m.run(|| task.as_mut().poll(cx))
    }
}
impl<T> Drop for On<T> {
    fn drop(&mut self) {
        self.machine.wakers.lock().unwrap().remove(&self.id);
    }
}

fn by_own_clock(d: Duration) -> Duration {
    let slow = HERE.with_borrow(|h| h.as_ref().map_or(0, |m| m.slow.load(Ordering::SeqCst)));
    d.mul_f64((1000 + slow) as f64 / 1000.0)
}

pub struct Dice;
impl rand::TryRng for Dice {
    type Error = Infallible;
    fn try_next_u32(&mut self) -> Result<u32, Infallible> {
        CHANCE.with_borrow_mut(|r| r.try_next_u32())
    }
    fn try_next_u64(&mut self) -> Result<u64, Infallible> {
        CHANCE.with_borrow_mut(|r| r.try_next_u64())
    }
    fn try_fill_bytes(&mut self, b: &mut [u8]) -> Result<(), Infallible> {
        CHANCE.with_borrow_mut(|r| r.try_fill_bytes(b))
    }
}

/// Tokio, but tasks belong to a machine and chance comes from the seed.
#[derive(Debug)]
pub struct Runtime;
impl AsyncRuntime for Runtime {
    type JoinError = tokio::task::JoinError;
    type JoinHandle<T: OptionalSend + 'static> = tokio::task::JoinHandle<T>;
    type Sleep = tokio::time::Sleep;
    type Instant = TokioInstant;
    type TimeoutError = tokio::time::error::Elapsed;
    type Timeout<R, T: Future<Output = R> + OptionalSend> = tokio::time::Timeout<T>;
    type ThreadLocalRng = Dice;
    type Mpsc = TokioMpsc;
    type Watch = TokioWatch;
    type Oneshot = TokioOneshot;
    type Mutex<T: OptionalSend + 'static> = TokioMutex<T>;

    fn spawn<T>(future: T) -> Self::JoinHandle<T::Output>
    where
        T: Future + OptionalSend + 'static,
        T::Output: OptionalSend + 'static,
    {
        match HERE.with_borrow(Clone::clone) {
            Some(machine) => {
                let id = machine.tasks.fetch_add(1, Ordering::SeqCst);
                tokio::spawn(On { machine, id, task: Some(Box::pin(future)) })
            }
            None => tokio::spawn(future),
        }
    }
    fn sleep(d: Duration) -> Self::Sleep {
        tokio::time::sleep(by_own_clock(d))
    }
    fn sleep_until(deadline: Self::Instant) -> Self::Sleep {
        use openraft_rt::Instant as _;
        let left = deadline.saturating_duration_since(TokioInstant::now());
        tokio::time::sleep(by_own_clock(left))
    }
    fn timeout<R, F: Future<Output = R> + OptionalSend>(d: Duration, f: F) -> Self::Timeout<R, F> {
        tokio::time::timeout(d, f)
    }
    fn timeout_at<R, F: Future<Output = R> + OptionalSend>(
        deadline: Self::Instant,
        f: F,
    ) -> Self::Timeout<R, F> {
        <TokioRuntime as AsyncRuntime>::timeout_at(deadline, f)
    }
    fn is_panic(e: &Self::JoinError) -> bool {
        e.is_panic()
    }
    fn thread_rng() -> Dice {
        Dice
    }
    fn new(_: usize) -> Runtime {
        Runtime
    }
    fn block_on<F, T>(&mut self, future: F) -> T
    where
        F: Future<Output = T>,
    {
        start(future)
    }
}
/// Tokio wakes the readers of a `watch` in a random order. Only `--cfg tokio_unstable` lets us choose the
/// seed of that too, so a seed does exactly the same again only when built with it.
#[allow(unexpected_cfgs)]
fn start<T>(f: impl Future<Output = T>) -> T {
    let mut b = tokio::runtime::Builder::new_current_thread();
    #[cfg(tokio_unstable)]
    b.rng_seed(tokio::runtime::RngSeed::from_bytes(&fastrand::u64(..).to_le_bytes()));
    b.enable_time().start_paused(true).build().unwrap().block_on(f)
}
/// Runs `f` with all chance taken from `seed`.
pub fn with_seed<T>(seed: u64, f: impl Future<Output = T>) -> T {
    BURNS.set(false);
    CHANCE.set(SmallRng::seed_from_u64(seed));
    fastrand::seed(seed);
    start(async {
        START.set(Some(tokio::time::Instant::now()));
        f.await
    })
}
