//! What the web console asks for.
use super::{
    shop::{SHOP, Shop, edit},
    *,
};
use crate::world::sleep_ms;
use kermanich_proto::{
    client::{Changes, Input},
    node::{SessionEvent, Size, WINDOW, cost},
};
use std::collections::BTreeMap;

struct Seen(BTreeMap<String, kermanich_proto::client::Brief>);
impl Seen {
    fn take(&mut self, c: Changes) {
        if c.restart {
            self.0.clear();
        }
        self.0.extend(c.objects.into_iter().map(|b| (b.id.to_string(), b)));
        c.gone.iter().for_each(|g| drop(self.0.remove(g.as_str())));
    }
}

#[test]
fn watching_ends_up_with_what_is_there() {
    paused(async {
        let mut s = Shop::new(11);
        let (tx, mut rx) = mpsc::channel(16);
        let api = s.core().api.clone();
        let watcher =
            tokio::spawn(
                async move { api.talk("kermanich-ui", Request::Watch, &tx, mpsc::channel(1).1).await },
            );
        let mut seen = Seen(BTreeMap::new());
        let Some(Reply::Changes(c)) = rx.recv().await else { panic!() };
        assert!(c.restart && c.objects.is_empty() && !c.more);
        s.commit().await.unwrap();
        s.settles(300).await;
        sleep_ms(1_000).await;
        while let Ok(Reply::Changes(c)) = rx.try_recv() {
            seen.take(c);
        }
        let v = s.core().db.view();
        let all: BTreeMap<String, _> =
            v.all_objects().iter().map(|o| (o.id.to_string(), crate::watch::brief(&v, o, false))).collect();
        assert!(all.len() > 3);
        for (k, b) in &all {
            assert_eq!(seen.0.get(k), Some(b));
        }
        assert_eq!(seen.0.len(), all.len());
        let shop = seen.0.values().find(|b| b.kind == "Service").unwrap();
        assert_eq!(shop.copies.map(|c| c.0 == c.1), Some(true));
        assert!(!shop.uses.is_empty());

        // The first version becomes the stable one. That is the last write.
        sleep_ms(30_000).await;
        while rx.try_recv().is_ok() {}
        // Nothing happens, so nothing is said and nothing is written.
        let before = s.core().db.view().revision();
        sleep_ms(600_000).await;
        assert_eq!(s.core().db.view().revision(), before);
        assert!(rx.try_recv().is_err());
        drop(rx);
        s.core()
            .db
            .commit({
                let mut tx = s.core().db.tx("t");
                let o = v.all_objects().remove(0);
                let mut new = v.object(&o.id).unwrap();
                new.status = Value::Int(1);
                tx.save(Some(&o), &new);
                tx
            })
            .await
            .unwrap();
        assert!(watcher.await.unwrap().is_err(), "the watcher ends when nobody listens");
    });
}

/// Settled shop with a command in it. `more` goes in, answers come out.
async fn exec(
    s: &Shop,
    command: &[&str],
    input: Vec<u8>,
) -> (tokio::task::JoinHandle<Result<Reply, Fault>>, mpsc::Sender<Input>, mpsc::Receiver<Reply>) {
    let (say, more) = mpsc::channel(4);
    let (tx, rx) = mpsc::channel(4);
    let r = Request::Exec {
        namespace: "/shop".into(),
        label: "Service/shop".into(),
        container: None,
        command: command.iter().map(|c| (*c).to_owned()).collect(),
        input,
        copy: None,
        terminal: Some(Size { rows: 30, cols: 90 }),
        more: true,
    };
    let api = s.core().api.clone();
    (tokio::spawn(async move { api.talk("alice (ui)", r, &tx, more).await }), say, rx)
}
fn text(r: Reply) -> String {
    let Reply::Session(SessionEvent::Output { bytes, .. }) = r else { panic!("{r:?}") };
    String::from_utf8(bytes).unwrap()
}

#[test]
fn a_terminal_both_ways() {
    paused(async {
        let mut s = Shop::new(12);
        s.commit().await.unwrap();
        s.settles(300).await;
        let (run, say, mut rx) = exec(&s, &["sh"], vec![]).await;
        say.send(Input::Bytes(b"ls\r".to_vec())).await.unwrap();
        assert_eq!(text(rx.recv().await.unwrap()), "ls\r");
        say.send(Input::Size(Size { rows: 10, cols: 20 })).await.unwrap();
        assert_eq!(text(rx.recv().await.unwrap()), "20x10");
        // Whoever leaves ends it on the node, and the audit log says who it was.
        assert_eq!(s.node.state.lock().unwrap().talks.len(), 1);
        run.abort();
        sleep_ms(100).await;
        assert!(s.node.state.lock().unwrap().talks.is_empty());
        let audit = s.core().db.view().audit();
        let e = audit.iter().find(|a| a.what == "terminal opened").unwrap();
        assert_eq!((e.who.as_str(), e.label.as_str()), ("alice (ui)", "Service/shop"));
    });
}

/// From a laptop to a port of a copy: which one, by whom, and never through an agent that cannot do it.
#[test]
fn a_connection_from_outside() {
    paused(async {
        let mut s = Shop::new(14);
        s.commit().await.unwrap();
        s.settles(300).await;
        let to = |port, look| Request::Connect {
            namespace: "/shop".into(),
            label: "Service/shop".into(),
            port,
            copy: None,
            look,
        };
        let Reply::Text(port) = s.core().ask(to(None, true)).await.unwrap() else { panic!("no port") };
        let e = s.core().ask(to(Some(9), true)).await.unwrap_err();
        assert!(e.code == "NoPort" && e.text.contains(&port), "{e:?}");
        let entries = |s: &Shop| {
            let audit = s.core().db.view().audit();
            audit.into_iter().filter(|a| a.what == crate::connect::WHAT).collect::<Vec<_>>()
        };
        assert!(entries(&s).is_empty(), "whoever only looks connects to nothing");
        let open = |s: &Shop, who: &'static str| {
            let (say, more) = mpsc::channel(4);
            let (tx, rx) = mpsc::channel(4);
            let (api, q) = (s.core().api.clone(), to(None, false));
            (tokio::spawn(async move { api.talk(who, q, &tx, more).await }), say, rx)
        };
        // Two at the same time, as a browser does it, and one entry for both.
        let (one, say, mut rx) = open(&s, "root");
        assert!(text(rx.recv().await.unwrap()).starts_with("port "));
        let (two, _say, mut other) = open(&s, "root");
        assert!(text(other.recv().await.unwrap()).starts_with("port "));
        say.send(Input::Bytes(b"hello".to_vec())).await.unwrap();
        assert_eq!(text(rx.recv().await.unwrap()), "hello");
        let all = entries(&s);
        assert_eq!((all.len(), all[0].who.as_str(), all[0].label.as_str()), (1, "root", "Service/shop"));
        // Much later it is worth a new one.
        sleep_ms(crate::connect::ONE_ENTRY_MS + 1).await;
        let (three, _say, mut rx) = open(&s, "root");
        rx.recv().await.unwrap();
        assert_eq!(entries(&s).len(), 2);
        // Whoever closes the laptop ends it on the machine too.
        [one, two, three].iter().for_each(|t| t.abort());
        sleep_ms(100).await;
        assert!(s.node.state.lock().unwrap().talks.is_empty());
    });
}

#[test]
fn nobody_fills_the_memory_of_the_other() {
    paused(async {
        let mut s = Shop::new(13);
        s.commit().await.unwrap();
        s.settles(300).await;
        // Nobody reads: the program stops after one window, and goes on when somebody reads.
        let (run, _say, mut rx) = exec(&s, &["flood", "5000"], vec![]).await;
        sleep_ms(5_000).await;
        let left = |s: &Shop| s.node.state.lock().unwrap().talks.values().next().unwrap().lines;
        let most = u64::from(5_000 - left(&s));
        assert!(most <= WINDOW / cost(7) + 10, "{most} lines were sent to somebody who does not read");
        let mut n = 0;
        while rx.recv().await.is_some() {
            n += 1;
        }
        assert_eq!(n, 5_000, "nothing is lost");
        assert!(matches!(run.await.unwrap(), Ok(Reply::Session(SessionEvent::Ended { .. }))));

        // The program reads nothing: at most one window of input leaves the core.
        let (run, say, _rx) = exec(&s, &["deaf"], vec![0; 10 << 20]).await;
        sleep_ms(5_000).await;
        let got = s.node.state.lock().unwrap().talks.values().find(|t| t.deaf).unwrap().input;
        assert!(got > 0 && got <= WINDOW, "{got}");
        drop(say);
        run.abort();
    });
}

#[test]
fn the_audit_log_backwards() {
    paused(async {
        let m = Machine::new(5);
        let c = m.run();
        for i in 0..2_500u64 {
            let mut tx = c.db.tx("somebody");
            tx.audit(None, &format!("thing {i}"), Value::Null);
            c.db.commit(tx).await.unwrap();
            // Much at once, and then long nothing.
            sleep_ms(if i == 1_000 { 40 * 86_400_000 } else { 1 }).await;
        }
        let ask = async |before, limit| match c.ask(Request::Activity { before, limit }).await.unwrap() {
            Reply::History(l) => l,
            x => panic!("{x:?}"),
        };
        let names = |l: &[kermanich_proto::client::AuditEntry]| {
            l.iter().map(|e| e.what.trim_start_matches("thing ").parse::<u64>().unwrap()).collect::<Vec<_>>()
        };
        let mut before = 0;
        let mut all = vec![];
        loop {
            let l = ask(before, 300).await;
            if l.is_empty() {
                break;
            }
            before = l[0].at;
            all = [names(&l), all].concat();
        }
        assert_eq!(all, (0..2_500).collect::<Vec<_>>());
    });
}

#[test]
fn a_change_of_copies_alone_is_no_wrong_plan() {
    paused(async {
        let mut s = Shop::new(12);
        s.commit().await.unwrap();
        s.settles(300).await;
        edit(&mut s.files, SHOP, "copies: 3", "copies: 4");
        s.commit().await.unwrap();
        s.settles(300).await;
        sleep_ms(5_000).await;
        for o in s.core().db.view().all_objects() {
            assert!(
                o.conditions.iter().all(|c| c.name != "PlanWasWrong"),
                "{}: {:?}",
                o.label(),
                o.conditions
            );
        }
    });
}

/// After `rotate` the old password must be able to go, although its database stays.
#[test]
fn an_owner_does_not_hold_what_it_gave_up() {
    paused(async {
        let mut s = Shop::new(13);
        s.commit().await.unwrap();
        s.settles(300).await;
        let db = &s.core().db;
        let v = db.view();
        let used = |v: &crate::db::View, id: &kermanich_model::Id| {
            crate::courier::placements(v).uses.iter().any(|u| u.1.secret == *id)
        };
        let old = v.all_objects().into_iter().find(|o| o.label() == "Secret/orders-app").unwrap();
        assert!(used(&v, &old.id));
        let mut tx = db.tx("t");
        let new = kermanich_model::Object { state: kermanich_model::State::Retiring, ..old.clone() };
        tx.save(Some(&old), &new);
        db.commit(tx).await.unwrap();
        assert!(!used(&db.view(), &old.id));
    });
}
