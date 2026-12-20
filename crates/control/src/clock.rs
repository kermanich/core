//! What the core does because time has passed, and not because something has changed.
use crate::{builtin::Context, operations, promote::Promoter, runs::Runs, scale, world::sleep_ms};
use std::sync::Arc;

const TICK_MS: u64 = 5_000;

/// Steps of workflows, and what a promotion asks of installations. Both may wait for Git, which must
/// not hold up the rest.
pub async fn run_workflows(c: Context, p: Option<Arc<Promoter>>) {
    let mut runs = Runs::default();
    loop {
        sleep_ms(TICK_MS).await;
        runs.tick(&c, p.as_deref()).await;
    }
}
pub async fn promote(p: Arc<Promoter>) {
    loop {
        sleep_ms(2 * TICK_MS).await;
        p.tick().await;
    }
}

pub async fn run(c: Context) {
    let (mut scaled, mut memory) = (0, Default::default());
    loop {
        sleep_ms(TICK_MS).await;
        let v = c.db.view();
        let mut tx = c.db.tx("core");
        operations::tidy(&v, &mut tx);
        if !tx.is_empty() {
            // Whoever was faster changed one of them, and the next tick looks again.
            let _ = c.db.commit(tx).await;
        }
        let now = c.db.world.now();
        if now >= scaled + scale::EVERY_MS {
            scaled = now;
            scale::look(&c, &mut memory).await;
        }
    }
}
