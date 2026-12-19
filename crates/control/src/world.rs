//! Time and random numbers. Everything in the core gets them from here, so that a test can decide both.
use kermanich_model::Id;
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::time::Instant;

#[derive(Clone)]
pub struct World(Arc<Inner>);
struct Inner {
    /// Simulated: milliseconds since 1970 at this instant of tokio's clock.
    start: Option<(u64, Instant)>,
    random: Mutex<fastrand::Rng>,
}
impl World {
    pub fn real() -> World {
        World(Arc::new(Inner { start: None, random: Mutex::new(fastrand::Rng::new()) }))
    }
    pub fn simulated(start: u64, seed: u64) -> World {
        let random = Mutex::new(fastrand::Rng::with_seed(seed));
        World(Arc::new(Inner { start: Some((start, Instant::now())), random }))
    }
    /// Milliseconds since 1970.
    pub fn now(&self) -> u64 {
        match self.0.start {
            Some((base, at)) => base + at.elapsed().as_millis() as u64,
            None => std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as u64),
        }
    }
    pub fn id(&self) -> Id {
        match self.0.start {
            Some(_) => Id::from_parts(self.now(), self.0.random.lock().unwrap().u128(..)),
            None => Id::fresh(),
        }
    }
    pub fn below(&self, n: u64) -> u64 {
        self.0.random.lock().unwrap().u64(..n.max(1))
    }
    /// `ms`, moved by up to `percent` in both directions.
    pub fn spread(&self, ms: u64, percent: u64) -> u64 {
        let width = ms * percent / 100;
        ms - width + self.below(2 * width + 1)
    }
}
/// Pause after the `n`th failure in a row: 1 s, doubling to 5 min.
pub fn pause(world: &World, failures: u32) -> u64 {
    world.spread((1000u64 << failures.saturating_sub(1).min(9)).min(300_000), 20)
}
pub async fn sleep_ms(ms: u64) {
    tokio::time::sleep(Duration::from_millis(ms)).await;
}
