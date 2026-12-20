//! How many calls may be made, for each account, region and API. Nobody publishes these limits, so
//! the rate is found by trying: it grows slowly, halves when the cloud says "slower", and then stays
//! a quarter below what was too much, for the other users of the account.
use crate::world::{World, sleep_ms};
use kermanich_proto::cloud::{BudgetRequest, BudgetUse, Place, Urgency};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex},
};
use tokio::sync::Notify;

/// Calls a second, in thousandths.
const START: f64 = 5_000.0;
const LEAST: f64 = 200.0;
const MOST: f64 = 50_000.0;
/// Growth of a budget that is really used: one tenth in this time.
const GROW_MS: f64 = 60_000.0;
/// What was too much an hour ago may be fine again.
const FORGET_MS: u64 = 3_600_000;
/// Answers to calls that left before the last "slower" say nothing new.
const ONCE_MS: u64 = 2_000;

struct Bucket {
    rate: f64,
    /// Calls that may be made now, in thousandths. At most one second's worth.
    room: f64,
    at: u64,
    /// Rate at which the cloud complained, and when.
    too_much: Option<(f64, u64)>,
    waiting: BTreeSet<(Urgency, u64)>,
    next: u64,
    calls: u64,
    throttled: u64,
    waited_ms: u64,
}
impl Bucket {
    fn new(now: u64) -> Bucket {
        Bucket {
            rate: START,
            room: START,
            at: now,
            too_much: None,
            waiting: BTreeSet::new(),
            next: 0,
            calls: 0,
            throttled: 0,
            waited_ms: 0,
        }
    }
    fn flow(&mut self, now: u64) {
        let passed = now.saturating_sub(self.at) as f64;
        self.at = now;
        self.room += self.rate * passed / 1000.0;
        // Only somebody who waits shows that more is needed.
        if !self.waiting.is_empty() {
            self.rate *= 1.1f64.powf(passed.min(GROW_MS) / GROW_MS);
        }
        let top = match self.too_much {
            Some((r, at)) if now < at + FORGET_MS => r * 0.75,
            _ => MOST,
        };
        self.rate = self.rate.min(top).max(LEAST);
        self.room = self.room.min(self.rate.max(1000.0));
    }
}

#[derive(Clone)]
pub struct Budgets(Arc<Inner>);
struct Inner {
    world: World,
    all: Mutex<BTreeMap<(Place, String), Bucket>>,
    moved: Notify,
}
/// Leaves the queue, also if the caller has gone away.
struct InQueue<'a>(&'a Inner, (Place, String), (Urgency, u64));
impl Drop for InQueue<'_> {
    fn drop(&mut self) {
        if let Some(b) = self.0.all.lock().unwrap().get_mut(&self.1) {
            b.waiting.remove(&self.2);
        }
        self.0.moved.notify_waiters();
    }
}
impl Budgets {
    pub fn new(world: World) -> Budgets {
        Budgets(Arc::new(Inner { world, all: Mutex::default(), moved: Notify::new() }))
    }
    pub async fn ask(&self, r: BudgetRequest) {
        match r {
            BudgetRequest::Take { place, api, calls, urgency } => {
                for _ in 0..calls.max(1) {
                    self.take((place.clone(), api.clone()), urgency).await;
                }
            }
            BudgetRequest::Throttled { place, api } => {
                let now = self.0.world.now();
                let mut all = self.0.all.lock().unwrap();
                let b = all.entry((place, api)).or_insert_with(|| Bucket::new(now));
                b.flow(now);
                b.throttled += 1;
                if b.too_much.is_none_or(|(_, at)| now > at + ONCE_MS) {
                    b.too_much = Some((b.rate, now));
                    b.rate = (b.rate / 2.0).max(LEAST);
                }
                b.room = b.room.min(0.0);
            }
        }
    }
    async fn take(&self, key: (Place, String), urgency: Urgency) {
        let i = &*self.0;
        let start = i.world.now();
        let me = {
            let mut all = i.all.lock().unwrap();
            let b = all.entry(key.clone()).or_insert_with(|| Bucket::new(start));
            b.next += 1;
            let me = (urgency, b.next);
            b.waiting.insert(me);
            me
        };
        let place = InQueue(i, key.clone(), me);
        loop {
            let moved = i.moved.notified();
            tokio::pin!(moved);
            moved.as_mut().enable();
            let wait = {
                let mut all = i.all.lock().unwrap();
                let b = all.get_mut(&key).expect("made above");
                let now = i.world.now();
                b.flow(now);
                if b.waiting.first() == Some(&me) {
                    if b.room >= 1000.0 {
                        b.room -= 1000.0;
                        b.calls += 1;
                        b.waited_ms += now - start;
                        break;
                    }
                    Some((((1000.0 - b.room) / b.rate * 1000.0).ceil() as u64).max(1))
                } else {
                    None
                }
            };
            match wait {
                // Somebody more urgent may come meanwhile. Then it is their turn.
                Some(ms) => tokio::select! {
                    () = sleep_ms(ms) => {}
                    () = &mut moved => {}
                },
                None => moved.await,
            }
        }
        drop(place);
    }
    pub fn uses(&self) -> Vec<BudgetUse> {
        let all = self.0.all.lock().unwrap();
        all.iter()
            .map(|((place, api), b)| BudgetUse {
                place: place.clone(),
                api: api.clone(),
                rate_milli: b.rate as u64,
                calls: b.calls,
                throttled: b.throttled,
                waiting: b.waiting.len() as u32,
                waited_ms: b.waited_ms,
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn place() -> Place {
        Place { cloud: "aws".into(), account: "1".into(), region: "r".into() }
    }
    fn take(urgency: Urgency) -> BudgetRequest {
        BudgetRequest::Take { place: place(), api: "x".into(), calls: 1, urgency }
    }
    #[tokio::test(start_paused = true)]
    async fn the_most_urgent_goes_first_and_nobody_is_faster_than_the_rate() {
        let b = Budgets::new(World::simulated(1_000_000, 1));
        let order = Arc::new(Mutex::new(vec![]));
        let start = tokio::time::Instant::now();
        let mut all = tokio::task::JoinSet::new();
        for i in 0..100 {
            let (b, order) = (b.clone(), order.clone());
            all.spawn(async move {
                let u = if i % 10 == 9 { Urgency::PersonWaits } else { Urgency::Drift };
                b.ask(take(u)).await;
                order.lock().unwrap().push(u);
            });
        }
        while all.join_next().await.is_some() {}
        let took = start.elapsed().as_secs_f64();
        assert!((15.0..25.0).contains(&took), "100 calls, 5 at once and then 5 a second, took {took} s");
        let o = order.lock().unwrap();
        let last = o.iter().rposition(|u| *u == Urgency::PersonWaits).unwrap();
        assert!(last < 16, "a person waited behind {last} others");
    }
    #[tokio::test(start_paused = true)]
    async fn slower_halves_it_and_keeps_a_quarter_free() {
        let b = Budgets::new(World::simulated(1_000_000, 1));
        b.ask(take(Urgency::Change)).await;
        for _ in 0..5 {
            b.ask(BudgetRequest::Throttled { place: place(), api: "x".into() }).await;
        }
        assert_eq!(b.uses()[0].rate_milli, 2500, "five complaints at once are one");
        let mut top = 0;
        for _ in 0..3000 {
            b.ask(take(Urgency::Change)).await;
            top = top.max(b.uses()[0].rate_milli);
        }
        assert_eq!(top, 3750);
    }
    #[tokio::test(start_paused = true)]
    async fn who_gives_up_does_not_block_the_queue() {
        let b = Budgets::new(World::simulated(1_000_000, 1));
        for _ in 0..5 {
            b.ask(take(Urgency::Change)).await;
        }
        let gone =
            tokio::time::timeout(std::time::Duration::from_millis(50), b.ask(take(Urgency::InProgress)));
        assert!(gone.await.is_err());
        b.ask(take(Urgency::Sweep)).await;
        assert_eq!(b.uses()[0].waiting, 0);
    }
}
