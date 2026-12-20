//! A few places, and a line in front of them where the more urgent goes first. With 100,000 objects to
//! look at and five calls a second the line is hours long, and a person's change must not stand at
//! its end.
use kermanich_proto::cloud::Urgency;
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};
use tokio::sync::Notify;

struct State {
    free: usize,
    next: u64,
    waiting: BTreeMap<(Urgency, u64), Arc<Notify>>,
}
#[derive(Clone)]
pub struct Line(Arc<Mutex<State>>);
pub struct Place(Line);
/// Leaves the line, also when the caller has gone away.
struct Waiting<'a>(&'a Line, (Urgency, u64));

impl Line {
    pub fn new(places: usize) -> Line {
        Line(Arc::new(Mutex::new(State { free: places, next: 0, waiting: BTreeMap::new() })))
    }
    pub async fn enter(&self, u: Urgency) -> Place {
        let (me, called) = {
            let mut s = self.0.lock().unwrap();
            if s.free > 0 && s.waiting.is_empty() {
                s.free -= 1;
                return Place(self.clone());
            }
            s.next += 1;
            let (me, called) = ((u, s.next), Arc::new(Notify::new()));
            s.waiting.insert(me, called.clone());
            (me, called)
        };
        let waiting = Waiting(self, me);
        loop {
            {
                let mut s = self.0.lock().unwrap();
                if s.free > 0 && s.waiting.first_key_value().is_some_and(|(k, _)| *k == me) {
                    s.free -= 1;
                    drop(s);
                    drop(waiting);
                    return Place(self.clone());
                }
            }
            called.notified().await;
        }
    }
    fn call(&self) {
        let s = self.0.lock().unwrap();
        if s.free > 0
            && let Some((_, first)) = s.waiting.first_key_value()
        {
            first.notify_one();
        }
    }
}
impl Drop for Place {
    fn drop(&mut self) {
        self.0.0.lock().unwrap().free += 1;
        self.0.call();
    }
}
impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        self.0.0.lock().unwrap().waiting.remove(&self.1);
        // It may have been called a moment ago. Then it is somebody else's turn.
        self.0.call();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[tokio::test(start_paused = true)]
    async fn the_urgent_go_first_and_nobody_is_forgotten() {
        let (l, order) = (Line::new(2), Arc::new(Mutex::new(vec![])));
        let mut all = tokio::task::JoinSet::new();
        for i in 0..300 {
            let (l, order) = (l.clone(), order.clone());
            all.spawn(async move {
                tokio::time::sleep(Duration::from_millis(i)).await;
                let u = if i % 10 == 0 { Urgency::Change } else { Urgency::Drift };
                // Some give up, also in the moment in which they are called.
                let limit = Duration::from_millis(if i % 7 == 0 { i % 50 } else { 1 << 40 });
                if let Ok(_place) = tokio::time::timeout(limit, l.enter(u)).await {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                    order.lock().unwrap().push(u);
                }
            });
        }
        while all.join_next().await.is_some() {}
        let o = order.lock().unwrap();
        assert!(o.len() > 250, "{}", o.len());
        let last = o.iter().rposition(|u| *u == Urgency::Change).unwrap();
        assert!(last < 80, "the last urgent one was number {last}");
        assert_eq!(l.0.lock().unwrap().free, 2);
        assert!(l.0.lock().unwrap().waiting.is_empty());
    }
}
