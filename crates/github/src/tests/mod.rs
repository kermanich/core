mod calls;
mod oidc;
mod texts;
mod webhooks;
mod worlds;

use crate::{
    client::Protection,
    sim::{APP, Sim, Time},
    *,
};
use std::sync::Arc;

const REPO: &str = "acme/shop";

fn repo() -> Repo {
    REPO.parse().unwrap()
}
fn check(outcome: Outcome, summary: &str) -> Check {
    Check {
        name: "kermanich".into(),
        id: "plans".into(),
        outcome,
        title: "plans".into(),
        summary: summary.into(),
    }
}

/// One simulated GitHub with one repository, and a client that has no restart behind it.
struct Desk {
    sim: Sim,
    time: Arc<Time>,
    c: Client,
}
impl Desk {
    async fn new() -> Desk {
        Desk::with(&[], |_| {}).await
    }
    async fn with(off: &[Protection], change: impl Fn(&mut Options)) -> Desk {
        let time = Arc::new(Time::default());
        let sim = Sim::start(1, time.clone()).await;
        sim.repository(REPO, false);
        let c = client(&sim, &time, off, |o| {
            o.settle_at_start = false;
            change(o);
        });
        Desk { sim, time, c }
    }
    async fn pull(&self, fork: bool) -> Pull {
        let n = self.sim.pull(REPO, "a change", "topic", fork);
        self.c.pull(&repo(), n).await.unwrap()
    }
}
fn client(sim: &Sim, time: &Arc<Time>, off: &[Protection], change: impl Fn(&mut Options)) -> Client {
    let mut o = Options { base: Some(sim.base.clone()), ..Options::default() };
    change(&mut o);
    let mut c = Client::new(APP, sim.signer(), time.clone(), o).unwrap();
    c.off = off.to_vec();
    c
}
