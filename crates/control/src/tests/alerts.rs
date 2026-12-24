//! What people are told, how often, and that two members never tell the same.
use super::{
    cluster::{World4, program},
    *,
};
use crate::{
    alerts::{AlertRow, Outward, ReceiverRow, Silent, settings},
    world::sleep_ms,
};
use kermanich_proto::cluster::{AlertsView, ClusterReply, ClusterRequest};
use kermanich_proto::secrets::Hidden;

/// Everybody outside: remembers what it got, and may refuse.
#[derive(Default)]
pub struct Outside {
    pub got: Mutex<Vec<(String, String, String)>>,
    pub mails: Mutex<Vec<(String, String)>>,
    pub calls: Mutex<Vec<u64>>,
    pub down: Mutex<Option<String>>,
    pub silent: Mutex<Vec<Silent>>,
    /// It takes the message, and the answer never comes.
    pub mute: AtomicBool,
}
impl Outward for Outside {
    fn call<'a>(
        &'a self,
        method: &'a str,
        url: &'a str,
        id: &'a str,
        body: Vec<u8>,
    ) -> BoxFuture<'a, Result<u16, String>> {
        Box::pin(async move {
            if self.down.lock().unwrap().as_deref() == Some(url) {
                return Ok(503);
            }
            if method == "GET" {
                self.calls.lock().unwrap().push(0);
                return Ok(200);
            }
            let body = String::from_utf8(body).unwrap();
            self.got.lock().unwrap().push((url.into(), id.into(), body));
            if self.mute.load(Relaxed) {
                std::future::pending::<()>().await;
            }
            Ok(204)
        })
    }
    fn mail<'a>(&'a self, m: &'a kermanich_github::mail::Mail) -> BoxFuture<'a, Result<(), String>> {
        assert_eq!(m.login.as_ref().map(|l| (l.0.as_str(), l.1.reveal())), Some(("me", &b"word"[..])));
        self.mails.lock().unwrap().push((m.subject.clone(), m.text.clone()));
        Box::pin(async { Ok(()) })
    }
    fn silent(&self) -> Vec<Silent> {
        self.silent.lock().unwrap().clone()
    }
}
const HOOK: &str = "https://hooks.example/T0/secret-part";
const ALIVE: &str = "https://alive.example/secret-part";
fn secret(name: &str, keys: &str) -> String {
    format!(
        "---\nkind: Secret\nname: {name}\nspec: {{source: {{import: {{keys: [{keys}]}}}}, access: [{{to: Telemetry/t}}]}}\n"
    )
}
pub(super) fn telemetry(more: &str) -> String {
    let all = [secret("hook", "url"), secret("alive", "url"), secret("mail", "username, password")].concat();
    format!(
        "{all}---
kind: Telemetry
name: t
spec:
  alerts:
    to:
      - {{name: chat, webhook: {{address: Secret/hook}}}}
      - {{name: ann, mail: {{server: \"smtp.example.com:587\", from: k@example.com, to: [ann@example.com], login: Secret/mail}}}}
    alive: {{address: Secret/alive}}
{more}"
    )
}
async fn ask(c: &Core, who: &str, q: ClusterRequest) -> Result<AlertsView, Fault> {
    let (tx, _rx) = mpsc::channel(16);
    match c.api.answer(who, Request::Cluster(q), &tx).await? {
        Reply::Cluster(ClusterReply::Alerts(a)) => Ok(a),
        x => panic!("{x:?}"),
    }
}
/// The files are applied, and a person has set the values.
pub(super) async fn begin(w: &World4, objects: &str, more: &str) {
    w.apply(&(telemetry(more) + objects)).await;
    for (name, keys) in [
        ("hook", vec![("url", HOOK)]),
        ("alive", vec![("url", ALIVE)]),
        ("mail", vec![("username", "me"), ("password", "word")]),
    ] {
        let keys: Vec<_> =
            keys.iter().map(|k| (k.0.to_owned(), Hidden::new(k.1.as_bytes().to_vec()))).collect();
        let id = w.object(&format!("Secret/{name}")).id;
        w.m.courier.used.lock().unwrap().insert(id, keys.clone());
        w.core().ask(Request::SetSecret { namespace: "/x".into(), name: name.into(), keys }).await.unwrap();
    }
    sleep_ms(5_000).await;
}
pub(super) fn got(w: &World4) -> Vec<serde_json::Value> {
    w.m.outward.got.lock().unwrap().iter().map(|g| serde_json::from_str(&g.2).unwrap()).collect()
}
pub(super) fn names(j: &serde_json::Value, k: &str) -> Vec<String> {
    j[k].as_array().unwrap().iter().map(|a| a["name"].as_str().unwrap().to_owned()).collect()
}
const M: u64 = 60_000;

#[test]
fn a_lost_machine_is_one_message_and_its_end_another() {
    paused(async {
        let mut w = World4::new(1, 3).await;
        begin(&w, &program("Service", "web", "web", "  copies: 3\n"), "    repeat: 1h\n").await;
        w.ready(60, "Service/web").await;
        sleep_ms(17 * M).await;
        assert!(got(&w).is_empty(), "nothing is wrong: {:?}", got(&w));
        // A quiet time writes nothing, also with somebody who listens.
        let before = w.m.commits.load(Relaxed);
        sleep_ms(10 * M).await;
        assert_eq!(w.m.commits.load(Relaxed), before);
        assert!(w.m.outward.calls.lock().unwrap().len() >= 25, "the address outside is called each minute");

        w.power_off(1);
        sleep_ms(4 * M).await;
        let g = got(&w);
        assert_eq!(g.len(), 1, "{g:?}");
        let machine = names(&g[0], "alerts");
        assert_eq!(machine.len(), 1, "what follows from it is not told: {machine:?}");
        assert!(machine[0].starts_with("machine:") && g[0]["alerts"][0]["urgent"] == true, "{g:?}");
        let all = w.m.outward.got.lock().unwrap()[0].2.clone() + &w.m.outward.mails.lock().unwrap()[0].1;
        assert!(!all.contains("secret-part"), "{all}");
        // It goes on, and is not told again before `repeat` is over.
        sleep_ms(55 * M).await;
        assert_eq!(got(&w).len(), 1);
        sleep_ms(7 * M).await;
        assert_eq!(names(&got(&w)[1], "alerts"), machine, "so that nobody forgets it");
        assert_eq!(w.core().status().await.get("alerts").and_then(Value::as_list).unwrap().len(), 1);

        w.power_on(1);
        sleep_ms(3 * M).await;
        assert_eq!(got(&w).len(), 2, "it is not over at once, because it may fall again");
        sleep_ms(4 * M).await;
        let g = got(&w);
        assert_eq!((g.len(), names(&g[2], "ended"), names(&g[2], "alerts")), (3, machine, vec![]), "{g:?}");
        sleep_ms(M).await;
        assert!(w.core().db.view().rows::<AlertRow>("").is_empty(), "nobody has to hear of it any more");
        assert_eq!(w.m.outward.mails.lock().unwrap().len(), 3);
    });
}
#[test]
fn an_alert_that_is_off_is_not_told() {
    paused(async {
        let mut w = World4::new(1, 3).await;
        begin(&w, &program("Service", "web", "web", "  copies: 3\n"), "    off: [machine]\n").await;
        w.ready(60, "Service/web").await;
        sleep_ms(17 * M).await;
        w.power_off(1);
        sleep_ms(30 * M).await;
        let told: Vec<_> = got(&w).iter().flat_map(|g| names(g, "alerts")).collect();
        assert!(!told.iter().any(|n| n.starts_with("machine:")), "{told:?}");
    });
}
#[test]
fn what_falls_and_stands_up_again_is_told_once() {
    paused(async {
        let mut w = World4::new(2, 1).await;
        begin(&w, "", "").await;
        // Off for 8 minutes and on for 2, again and again.
        for _ in 0..5 {
            w.power_off(0);
            sleep_ms(8 * M).await;
            w.power_on(0);
            sleep_ms(2 * M).await;
        }
        assert_eq!(got(&w).len(), 1, "{:?}", got(&w));
        sleep_ms(10 * M).await;
        let g = got(&w);
        assert_eq!((g.len(), names(&g[1], "ended").len()), (2, 1), "{g:?}");
    });
}
#[test]
fn one_that_leads_after_the_other_tells_nothing_twice() {
    paused(async {
        let mut w = World4::new(3, 3).await;
        begin(&w, "", "").await;
        w.power_off(2);
        sleep_ms(4 * M).await;
        assert_eq!(got(&w).len(), 1);
        // Another one leads, several times.
        for _ in 0..5 {
            w.start();
            sleep_ms(3 * M).await;
        }
        assert_eq!(got(&w).len(), 1, "{:?}", got(&w));

        // The one case that nobody can close: it dies after the message has left and before it is noted.
        w.m.outward.mute.store(true, Relaxed);
        w.power_off(1);
        sleep_ms(12 * M).await;
        let ids = |w: &World4| -> Vec<String> {
            w.m.outward.got.lock().unwrap().iter().map(|g| g.1.clone()).collect()
        };
        assert_eq!(ids(&w).len(), 2);
        w.m.outward.mute.store(false, Relaxed);
        w.start();
        sleep_ms(3 * M).await;
        let ids = ids(&w);
        assert_eq!(ids.len(), 3, "sent again, because nobody knows whether it arrived");
        assert_eq!(ids[1], ids[2], "with the same ID, so that a receiver can see it");
    });
}
#[test]
fn one_that_leads_no_more_sends_nothing() {
    paused(async {
        let mut w = World4::new(4, 2).await;
        begin(&w, "", "").await;
        w.power_off(1);
        // Every write of this member is refused from now on, as after the loss of its term.
        w.core().fuse.blown.store(true, Relaxed);
        sleep_ms(8 * M).await;
        assert!(got(&w).is_empty(), "{:?}", got(&w));
        let calls = w.m.outward.calls.lock().unwrap().len();
        sleep_ms(8 * M).await;
        assert_eq!(
            w.m.outward.calls.lock().unwrap().len(),
            calls,
            "whoever cannot do its work does not say that all is well"
        );
        w.start();
        sleep_ms(8 * M).await;
        assert_eq!(got(&w).len(), 1);
    });
}
#[test]
fn a_receiver_that_is_down_gets_it_later_and_the_others_hear_of_it() {
    paused(async {
        let mut w = World4::new(5, 2).await;
        begin(&w, "", "").await;
        *w.m.outward.down.lock().unwrap() = Some(HOOK.into());
        w.power_off(1);
        sleep_ms(20 * M).await;
        assert!(got(&w).is_empty());
        let a = ask(w.core(), "root", ClusterRequest::Alerts).await.unwrap();
        assert_eq!(a.receivers[0].wrong.as_deref(), Some("answers 503"));
        assert_eq!((a.receivers[1].wrong.clone(), a.receivers[2].kind.as_str()), (None, "alive"));
        let mails = w.m.outward.mails.lock().unwrap().clone();
        assert_eq!(mails.len(), 2, "{mails:?}");
        assert!(mails[1].1.contains("alerts do not reach `chat`: answers 503"), "{mails:?}");
        *w.m.outward.down.lock().unwrap() = None;
        sleep_ms(11 * M).await;
        let g = got(&w);
        assert_eq!(g.len(), 1, "{g:?}");
        assert!(names(&g[0], "alerts")[0].starts_with("machine:"), "and not that it was down itself: {g:?}");
    });
}
#[test]
fn a_time_to_be_quiet() {
    // START is 2026-02-02 02:40 UTC.
    let s = |q: &str| {
        settings(&Value::from_json(
            &serde_json::json!({"alerts": {"quiet": serde_json::from_str::<serde_json::Value>(q).unwrap()}}),
        ))
    };
    assert!(s(r#"{"from": "22:00", "until": "07:00", "zone": "Europe/Berlin"}"#).is_ok());
    for bad in [
        r#"{"from": "24:00", "until": "07:00"}"#,
        r#"{"from": "7:00", "until": "08:00"}"#,
        r#"{"from": "07:00", "until": "07:00"}"#,
        r#"{"from": "22:00", "until": "07:00", "zone": "Mars"}"#,
    ] {
        assert!(s(bad).is_err(), "{bad}");
    }
    paused(async {
        let mut w = World4::new(6, 2).await;
        begin(&w, "", "    quiet: {from: \"22:00\", until: \"04:00\", zone: Europe/Berlin}\n").await;
        w.nodes[0].0.state.lock().unwrap().pool =
            Some(kermanich_proto::node::Pool { used: 85, ..Default::default() });
        sleep_ms(8 * M).await;
        assert!(got(&w).is_empty(), "a disk that fills up can wait for the morning");
        assert_eq!(ask(w.core(), "root", ClusterRequest::Alerts).await.unwrap().alerts.len(), 1);
        w.power_off(1);
        sleep_ms(8 * M).await;
        assert_eq!(got(&w).len(), 1, "a lost machine cannot");
        assert_eq!(got(&w)[0]["alerts"].as_array().unwrap().len(), 1);
        // 04:00 in Berlin is 03:00 UTC, 20 min after the start.
        sleep_ms(10 * M).await;
        let g = got(&w);
        assert_eq!((g.len(), names(&g[1], "alerts").len()), (2, 1), "{g:?}");
        assert!(names(&g[1], "alerts")[0].starts_with("full:"));

        // It got worse: that is news, although it was told.
        w.nodes[0].0.state.lock().unwrap().pool =
            Some(kermanich_proto::node::Pool { used: 96, ..Default::default() });
        sleep_ms(10 * M).await;
        assert_eq!(got(&w)[2]["alerts"][0]["urgent"], true);
    });
}
/// Deleted files come back with a trim, but not what a snapshot holds. So whoever deletes and sees nothing change has
/// to read why.
#[test]
fn a_full_pool_says_what_snapshots_hold() {
    let pool = |used, held| Some(kermanich_proto::node::Pool { used, held, ..Default::default() });
    paused(async {
        let w = World4::new(16, 2).await;
        begin(&w, "", "").await;
        w.nodes[0].0.state.lock().unwrap().pool = pool(85, Some(12 << 30));
        sleep_ms(5 * M).await;
        let a = ask(w.core(), "root", ClusterRequest::Alerts).await.unwrap().alerts;
        assert!(a.len() == 1 && a[0].text.contains("Snapshots hold 12 GiB"), "{a:?}");
        // They are gone, and the room of deleted files is back.
        w.nodes[0].0.state.lock().unwrap().pool = pool(20, None);
        sleep_ms(10 * M).await;
        let a = ask(w.core(), "root", ClusterRequest::Alerts).await.unwrap().alerts;
        assert!(a.iter().all(|a| a.ended > 0), "{a:?}");
    });
}
#[test]
fn a_person_makes_it_quiet_for_a_time() {
    paused(async {
        let mut w = World4::new(7, 2).await;
        begin(&w, "", "").await;
        let quiet = |alert: Option<String>, minutes: u64| ClusterRequest::QuietAlerts {
            alert,
            for_ms: minutes * M,
            reason: "moving the rack".into(),
        };
        let e = ask(w.core(), "root", quiet(Some("machine:x".into()), 1)).await.unwrap_err();
        assert_eq!(e.code, "NotFound");
        assert_eq!(ask(w.core(), "root", quiet(None, 31 * 24 * 60)).await.unwrap_err().code, "TooLong");
        let a = ask(w.core(), "root", quiet(None, 15)).await.unwrap();
        assert_eq!((a.quiet[0].alert.clone(), a.quiet[0].reason.as_str()), (None, "moving the rack"));
        w.power_off(1);
        sleep_ms(12 * M).await;
        assert!(got(&w).is_empty());
        sleep_ms(5 * M).await;
        assert_eq!(got(&w).len(), 1, "what goes on after that time is told");
        assert!(ask(w.core(), "root", ClusterRequest::Alerts).await.unwrap().quiet.is_empty());
        ask(w.core(), "root", quiet(Some(names(&got(&w)[0], "alerts")[0].clone()), 60)).await.unwrap();
        w.power_on(1);
        sleep_ms(15 * M).await;
        assert_eq!(got(&w).len(), 1);
    });
}
#[test]
fn a_program_that_never_gets_ready_and_a_question() {
    paused(async {
        let w = World4::new(8, 1).await;
        // `broken` never gets ready.
        begin(&w, &program("Service", "bad", "broken", ""), "").await;
        sleep_ms(14 * M).await;
        assert!(got(&w).is_empty(), "{:?}", got(&w));
        sleep_ms(4 * M).await;
        let g = got(&w);
        assert_eq!(names(&g[0], "alerts"), ["ready:/x/Service/bad"], "{g:?}");
        let next = g[0]["alerts"][0]["next"].as_str().unwrap();
        assert_eq!(next, "kermanich why Service/bad -n /x");
    });
}
#[test]
fn an_own_rule_in_the_files() {
    let rule = |more: &str| format!("---\nkind: Alert\nname: slow\nspec: {{about: Service/web, {more}}}\n");
    paused(async {
        let w = World4::new(9, 1).await;
        let web = program("Service", "web", "web", "").replace("to: web}", "to: web, protocol: http}");
        begin(
            &w,
            &(web.clone() + &rule("check: {errorRate: {max: 1%}}, for: 3m, next: \"look at the wiki\"")),
            "",
        )
        .await;
        w.ready(60, "Service/web").await;
        let count = async |errors: u64, minutes: u64| {
            let service = w.object("Service/web").id;
            let row = w.core().db.view().row::<crate::rollout::RolloutRow>(service.as_str()).unwrap();
            let version = row.stable.or(row.run.map(|r| r.to)).unwrap().version;
            let node = w.nodes[0].0.id.clone();
            let since = w.m.world.now();
            for i in 0..minutes * 6 {
                let http = kermanich_proto::numbers::HttpCounts {
                    since,
                    requests: 100 * i,
                    errors: errors * i,
                    ..Default::default()
                };
                let one = kermanich_proto::numbers::VersionNumbers {
                    service: service.clone(),
                    port: 80,
                    version: version.clone(),
                    http: kermanich_proto::numbers::Measured::Known(http),
                    connections: kermanich_proto::numbers::Measured::Missing("-".into()),
                };
                let now = w.m.world.now();
                let n =
                    kermanich_proto::numbers::Numbers { agent_started: since, at: now, versions: vec![one] };
                w.core().links.nodes.health.lock().unwrap().add(&node, n, now);
                sleep_ms(10_000).await;
            }
        };
        count(0, 10).await;
        assert!(got(&w).is_empty(), "{:?}", got(&w));
        count(5, 10).await;
        let g = got(&w);
        assert_eq!(names(&g[0], "alerts"), ["alert:/x/Alert/slow"], "{g:?}");
        let a = &g[0]["alerts"][0];
        assert_eq!(a["next"], "look at the wiki");
        assert!(a["text"].as_str().unwrap().ends_with("the limit is 1.00 %"), "{a}");
        count(0, 15).await;
        assert_eq!(names(&got(&w)[1], "ended"), ["alert:/x/Alert/slow"]);
        // No numbers at all are not good news.
        w.nodes[0].0.state.lock().unwrap().no_numbers = true;
        sleep_ms(25 * M).await;
        assert_eq!(names(&got(&w)[2], "alerts"), ["alert:/x/Alert/slow/blind"], "{:?}", got(&w));

        for (more, says) in [
            ("check: {errorRate: {max: \"1\"}}", "is no share"),
            ("check: {}", "exactly one of"),
            ("check: {time: {max: 1s}}, window: 1h", "is from 1m to 15m"),
        ] {
            let all = telemetry("") + &web + &rule(more);
            let e = w.core().apply(&super::cluster::files(&all), "targets/dev").await.map(drop).unwrap_err();
            assert!(format!("{e:?}").contains(says), "{e:?}");
        }
    });
}
#[test]
fn what_cannot_work_is_refused_in_the_plan() {
    paused(async {
        let w = World4::new(10, 1).await;
        let t = |alerts: &str, secrets: &str| {
            format!("{secrets}---\nkind: Telemetry\nname: t\nspec: {{alerts: {alerts}}}\n")
        };
        let hook = "{to: [{name: a, webhook: {address: Secret/hook}}]}";
        for (text, says) in [
            (
                t(hook, &secret("hook", "url").replace("Telemetry/t", "Service/x")),
                "does not list Telemetry/t",
            ),
            (t(hook, &secret("hook", "address")), "with `import` and the keys `url`"),
            (t("{to: [{name: a}]}", ""), "needs either `webhook` or `mail`"),
            (
                t("{to: [{name: alive, mail: {server: \"a:25\", from: a@b.c, to: [a@b.c]}}]}", ""),
                "is not `alive`",
            ),
            (t("{to: [{name: a, mail: {server: a, from: a@b.c, to: [a@b.c]}}]}", ""), "smtp.example.com:587"),
            (
                t("{to: [{name: a, mail: {server: \"a:25\", from: a@b.c, to: [\"a@b.c\\nx\"]}}]}", ""),
                "1 to 20 addresses",
            ),
            (t("{repeat: 1m}", ""), "at least 1h"),
        ] {
            let e = w.core().apply(&super::cluster::files(&text), "targets/dev").await.map(drop).unwrap_err();
            assert!(format!("{e:?}").contains(says), "{says}: {e:?}");
        }
    });
}
#[test]
fn a_test_message_and_who_may_send_it() {
    paused(async {
        let w = World4::new(11, 1).await;
        let e = ask(w.core(), "root", ClusterRequest::TestAlerts).await.unwrap_err();
        assert_eq!(e.code, "NoReceiver");
        begin(&w, "", "").await;
        let grant =
            |person: &str, role| ClusterRequest::Grant { person: person.into(), namespace: "/".into(), role };
        let (tx, _rx) = mpsc::channel(16);
        for (p, r) in [
            ("eve", kermanich_proto::cluster::Role::Viewer),
            ("ops", kermanich_proto::cluster::Role::Operator),
        ] {
            w.core().api.answer("root", Request::Cluster(grant(p, r)), &tx).await.unwrap();
        }
        assert_eq!(ask(w.core(), "eve", ClusterRequest::TestAlerts).await.unwrap_err().code, "NotAllowed");
        ask(w.core(), "eve", ClusterRequest::Alerts).await.unwrap();
        *w.m.outward.down.lock().unwrap() = Some(ALIVE.into());
        let a = ask(w.core(), "ops", ClusterRequest::TestAlerts).await.unwrap();
        let wrong: Vec<_> = a.receivers.iter().map(|r| r.wrong.as_deref()).collect();
        assert_eq!(wrong, [None, None, Some("answers 503")]);
        assert!(got(&w)[0]["subject"].as_str().unwrap().contains("this is a test"));
        assert!(w.core().db.view().rows::<ReceiverRow>("").is_empty());
    });
}

/// The program and the docs are two things, and the address between them breaks without a word.
#[test]
fn every_alert_has_a_page() {
    use crate::alerts::{PAGES, page_of};
    let folder = kermanich_docs::folder().join("alerts");
    let read = |slug: &str| std::fs::read_to_string(folder.join(format!("{slug}.md"))).unwrap_or_default();
    let index = read("index");
    let mut bad = vec![];
    for (form, slug) in PAGES {
        let t = read(slug);
        // `machine:<machine>/keys` on the page is `machine:*/keys` here.
        let mut named = String::new();
        for p in t.split('<') {
            named.push_str(p.split_once('>').map_or(p, |x| x.1));
            named.push('*');
        }
        if !named.contains(&format!("`{form}"))
            && !named.contains(&format!("`{}", form.trim_end_matches('*')))
        {
            bad.push(format!("{slug}.md does not name `{form}`"));
        }
        for h in ["What it means", "What to do", "When it is over"] {
            if !t.contains(&format!("\n## {h}\n")) {
                bad.push(format!("{slug}.md does not say: {h}"));
            }
        }
        if !index.contains(&format!("]({slug}.md)")) {
            bad.push(format!("index.md does not name {slug}.md"));
        }
    }
    for f in std::fs::read_dir(folder).unwrap() {
        let f = f.unwrap().file_name().into_string().unwrap();
        let slug = f.trim_end_matches(".md");
        if slug != "index" && !PAGES.iter().any(|p| p.1 == slug) {
            bad.push(format!("no alert leads to {f}"));
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
    for (alert, slug) in [
        ("machine:m2", "machine-lost"),
        ("machine:m2/keys", "machine-keys"),
        ("ready:/shop/Service/keys", "not-ready"),
        ("address:2001:db8::80", "address-nowhere"),
        ("address:10.0.0.80/twice", "address-twice"),
        ("hardware:m1/disk-sda/silent", "disk-silent"),
        ("hardware:m1/disk-sda/worn", "disk-failing"),
        ("hardware:m1/memory/corrected", "memory"),
        ("updates:m3/old", "updates-old"),
        ("alert:/shop/Alert/blind", "own-rule"),
        ("alert:/shop/Alert/slow/blind", "own-rule-blind"),
        ("volume:/shop/Volume/data/taken", "volume-taken"),
        ("volume-backup:/shop/Volume/taken", "volume-backup-unproven"),
        ("something new", "index"),
    ] {
        assert_eq!(page_of(alert), slug, "{alert}");
    }
}

/// What an engine wrote into the status decides, and a word that nobody understands is not "good".
#[test]
fn a_backup_that_does_not_work_is_told() {
    use crate::alerts::backup_of;
    use serde_json::json;
    const DAY: u64 = 24 * 60 * M;
    let now = 100 * DAY;
    let of = |status: serde_json::Value, created: u64| {
        let all = backup_of(&Value::from_json(&status), created, now);
        all.into_iter().map(|(what, text, since, after)| (what, text, since + after)).collect::<Vec<_>>()
    };
    let good =
        json!({"backup": {"word": "good"}, "backupTest": {"word": "good", "lastGood": now - 13 * DAY}});
    assert_eq!(of(good, 0), []);
    assert_eq!(of(json!({"backup": null, "backupTest": null}), 0), [], "it has none, and the plan said so");
    for word in ["behind", "never", "not known", "something new"] {
        let all = of(json!({"backup": {"word": word, "trouble": "the login was refused"}}), now);
        assert_eq!(all.len(), 1, "{word}");
        assert!(
            all[0].0 == "data" && all[0].1.contains("the login was refused") && all[0].2 > now,
            "{all:?}"
        );
    }
    let failed = json!({"backupTest": {"word": "failed", "text": "an index", "lastGood": now}});
    assert!(matches!(&of(failed, 0)[..], [("test", t, at)] if t.contains("an index") && *at == now));
    let old = json!({"backup": {"word": "good"}, "backupTest": {"word": "good", "lastGood": now - 15 * DAY}});
    assert_eq!(of(old, 0).len(), 1);
    let never = json!({"backupTest": {"word": "never"}});
    assert_eq!((of(never.clone(), now - 13 * DAY).len(), of(never, now - 15 * DAY).len()), (0, 1));
}
