//! Public names: from nothing to a certificate that browsers trust, through port 80 of our own machines, and what
//! happens when the authority is slow, gone, wrong or strict. The authorities are simulated (`kermanich_acme::sim`).
use super::{cluster::*, node::FakeNode, *};
use crate::{
    builtin::{
        certificate::{Authorities, CertificateRow},
        zone::Dns,
    },
    world::sleep_ms,
};
use kermanich_acme::{Answer, Ask, Probe, Said, Wire, leaf, sim::Authority};
use kermanich_dns::sim::{FIRST, RESOLVER, Servers};
use kermanich_proto::{
    client::{Reply, Request},
    cluster::{ClusterReply, ClusterRequest},
};

const HOUR: u64 = 3_600_000;
const DAY: u64 = 24 * HOUR;

/// What the world outside sees of the installation.
#[derive(Default)]
struct Outside {
    nodes: Vec<FakeNode>,
    /// The machine that has the address of all names.
    at: usize,
    /// Port 80 leads to somebody else, or to nobody.
    stranger: bool,
    closed: bool,
}
type Shared = Arc<Mutex<Outside>>;
fn answer(o: &Shared, host: &str, path: &str) -> Result<String, String> {
    let o = o.lock().unwrap();
    if o.closed {
        return Err("connection refused".into());
    }
    if o.stranger {
        return Ok("<html>welcome to nginx".into());
    }
    o.nodes.get(o.at).ok_or("nobody")?.see(|s| {
        let all = s.edge.iter().flat_map(|e| &e.proofs);
        let mut mine = all.filter(|p| p.host == host && p.path() == path);
        if s.off {
            Err("no answer".into())
        } else {
            Ok(mine.next().map_or(String::new(), |p| p.text.clone()))
        }
    })
}
struct Eyes(Shared);
impl Probe for Eyes {
    fn ask<'a>(&'a self, host: &'a str, path: &'a str) -> BoxFuture<'a, Said> {
        Box::pin(async move { vec![([192, 0, 2, 7].into(), answer(&self.0, host, path))] })
    }
}
/// The real authority and its service for tests.
struct Both(Authority, Authority, Flare);
impl Wire for Both {
    fn send(&self, q: Ask) -> BoxFuture<'_, Result<Answer, String>> {
        if q.url.starts_with("https://api.cloudflare.com/") {
            assert!(q.token.is_some());
            return Box::pin(async move { self.2.answer(&q) });
        }
        assert!(q.token.is_none(), "the token goes to nobody else");
        if self.1.has(&q.url) { self.1.send(q) } else { self.0.send(q) }
    }
}
/// A zone at Cloudflare, as its documentation describes the calls. The records are those of the name servers.
#[derive(Clone)]
struct Flare {
    dns: Servers,
    /// ID, name and text.
    records: Arc<Mutex<Vec<(String, String, String)>>>,
    /// Methods and paths that were asked for.
    calls: Arc<Mutex<Vec<String>>>,
}
const FLARE_ZONE: &str = "0123456789abcdef0123456789abcdef";
const FLARE_TOKEN: &str = "only-this-zone";
impl Flare {
    fn answer(&self, q: &Ask) -> Result<Answer, String> {
        use serde_json::json;
        let say = |status, body: serde_json::Value| {
            Ok(Answer { status, body: body.to_string().into_bytes(), ..Answer::default() })
        };
        let no = |status, text: &str| say(status, json!({"success": false, "errors": [{"message": text}]}));
        if q.token.as_ref().unwrap().reveal() != FLARE_TOKEN.as_bytes() {
            return no(403, "Authentication error");
        }
        let base = format!("https://api.cloudflare.com/client/v4/zones/{FLARE_ZONE}/dns_records");
        let Some(rest) = q.url.strip_prefix(&base) else { return no(404, "Could not route") };
        self.calls.lock().unwrap().push(format!("{} {rest}", q.method));
        let mut all = self.records.lock().unwrap();
        match q.method {
            "GET" => {
                let name = rest.split("name=").nth(1).unwrap().split('&').next().unwrap();
                let mine = all.iter().filter(|r| r.1 == name);
                let list: Vec<_> = mine
                    .map(
                        |r| json!({"id": r.0, "type": "TXT", "name": r.1, "content": format!("\"{}\"", r.2)}),
                    )
                    .collect();
                say(200, json!({"success": true, "errors": [], "result": list}))
            }
            "POST" => {
                let b: serde_json::Value = serde_json::from_slice(&q.body).unwrap();
                let text = b["content"].as_str().unwrap().trim_matches('"').to_owned();
                let name = b["name"].as_str().unwrap().to_owned();
                if all.iter().any(|r| (&r.1, &r.2) == (&name, &text)) {
                    return no(400, "An identical record already exists.");
                }
                self.dns.text(&name, &text);
                let id = format!("{:032x}", self.calls.lock().unwrap().len());
                all.push((id, name, text));
                say(200, json!({"success": true, "errors": [], "result": {}}))
            }
            "DELETE" => {
                let i = all.iter().position(|r| rest == format!("/{}", r.0)).expect("one that is there");
                let r = all.remove(i);
                self.dns.remove(&r.1, &r.2);
                say(200, json!({"success": true, "errors": [], "result": {"id": r.0}}))
            }
            m => panic!("{m}"),
        }
    }
}
struct Town {
    w: World4,
    out: Shared,
    live: Authority,
    test: Authority,
    dns: Servers,
    flare: Flare,
}
/// The value of the key for the zone, as in the file of the name server.
const KEY: &str = "MDEyMzQ1Njc4OWFiY2RlZjAxMjM0NTY3ODlhYmNkZWY=";
impl Town {
    async fn new(seed: u64, count: u8, days: u64) -> Town {
        let mut m = Machine::new(seed);
        let (out, world) = (Shared::default(), m.world.clone());
        let seen = out.clone();
        let clock = m.world.clone();
        let dns = Servers::new(move || clock.now());
        dns.zone("example.com");
        dns.key("proof", b"0123456789abcdef0123456789abcdef", &["_acme-challenge.example.com"]);
        let records = dns.clone();
        let mut live = Authority::new(move || world.now(), Arc::new(move |n| records.texts(n)))
            .with_port80(Arc::new(move |host, path| answer(&seen, host, path)));
        live.days = days;
        let test = live.other("acme-tests.test");
        let flare = Flare { dns: dns.clone(), records: Arc::default(), calls: Arc::default() };
        m.authorities = Authorities {
            wire: Arc::new(Both(live.clone(), test.clone(), flare.clone())),
            probe: Arc::new(Eyes(out.clone())),
            dns: Dns { net: Arc::new(dns.clone()), resolvers: Some(vec![RESOLVER.parse().unwrap()]) },
            ..Authorities::default()
        };
        let w = World4::of(m, count).await;
        out.lock().unwrap().nodes = w.nodes.iter().map(|n| n.0.clone()).collect();
        Town { w, out, live, test, dns, flare }
    }
    fn authority(&self) -> String {
        format!(
            "---\nkind: Authority\nname: main\nspec: {{acme: {{directory: \"{}\", rehearse: \"{}\", agreeToTerms: true}}}}\n",
            self.live.directory(),
            self.test.directory()
        )
    }
    fn row(&self, name: &str) -> Option<CertificateRow> {
        self.w.core().db.view().row(self.w.object(&format!("Domain/{name}")).id.as_str())
    }
    async fn issued(&self, seconds: u64, name: &str) {
        self.w.until(seconds, "a certificate", || self.row(name).is_some_and(|r| r.good.is_some())).await;
    }
    fn status(&self, name: &str) -> String {
        format!("{:?}", self.w.object(&format!("Domain/{name}")).status)
    }
    /// Everything that a person reads about it.
    fn says(&self, name: &str) -> String {
        format!("{} {}", self.w.why(&format!("Domain/{name}")), self.status(name))
    }
    async fn alerts(&self) -> Vec<(String, bool)> {
        match self.w.core().ask(Request::Cluster(ClusterRequest::Alerts)).await.unwrap() {
            Reply::Cluster(ClusterReply::Alerts(a)) => {
                let on = a.alerts.into_iter().filter(|x| x.ended == 0 && x.name.starts_with("certificate:"));
                on.map(|x| (x.name, x.urgent)).collect()
            }
            x => panic!("{x:?}"),
        }
    }
}
fn domain(name: &str, host: &str) -> String {
    format!(
        "---\nkind: Domain\nname: {name}\nspec: {{dnsName: {host}, visibility: public, to: Entry/public, certificate: {{from: acme, authority: Authority/main}}}}\n"
    )
}
const ENTRY: &str = "---\nkind: Entry\nname: public\nspec: {}\n";
fn web(host: &str) -> String {
    program("Service", "web", "web", "  copies: 1\n")
        + &format!("---\nkind: Route\nname: web\nspec: {{hosts: [{host}], to: Service/web}}\n")
}

#[test]
fn from_nothing_to_a_certificate_while_the_address_moves() {
    paused(async {
        let t = Town::new(1, 3, 90).await;
        let all = ENTRY.to_owned()
            + &t.authority()
            + &domain("shop", "shop.example.com")
            + &web("shop.example.com");
        t.w.apply(&all).await;
        // As soon as an order is open the address goes to another machine, and later to the third one.
        t.w.until(60, "an order", || t.row("shop").is_some_and(|r| r.open.is_some())).await;
        t.out.lock().unwrap().at = 1;
        t.w.until(120, "the rehearsal", || t.row("shop").is_some_and(|r| r.rehearsed.is_some())).await;
        assert_eq!((t.test.count().1, t.live.count().1), (1, 0), "the one for tests comes first");
        t.out.lock().unwrap().at = 2;
        t.issued(120, "shop").await;
        t.w.ready(60, "Domain/shop").await;
        t.w.ready(120, "Route/web").await;
        assert_eq!((t.test.count(), t.live.count()), ((1, 1, 1), (1, 1, 1)));

        let good = t.row("shop").unwrap().good.unwrap();
        assert_eq!(good.version, 2, "the key of the rehearsal is not used again");
        assert_eq!(leaf(&good.chain).unwrap().until, good.until);
        for n in &t.w.nodes {
            n.0.see(|s| {
                let e = s.edge.as_ref().unwrap();
                assert!(e.proofs.is_empty(), "nothing is left on port 80");
                let c = &e.hosts[0].certificates;
                assert_eq!((c.len(), &c[0].chain), (1, &good.chain));
            });
        }
        let s = t.status("shop");
        assert!(s.contains("Issued") && s.contains("renews"), "{s}");
        t.w.fine();
    });
}
#[test]
fn a_restart_at_any_moment_costs_one_order_at_most() {
    paused(async {
        for k in 0..24 {
            let mut t = Town::new(100 + k, 1, 90).await;
            let all = ENTRY.to_owned() + &t.authority() + &domain("shop", "shop.example.com");
            t.w.apply(&all).await;
            // A step of the order takes some tens of milliseconds.
            sleep_ms(k * 137).await;
            t.w.start();
            t.issued(300, "shop").await;
            t.w.pass(HOUR).await;
            let (live, test) = (t.live.count(), t.test.count());
            assert_eq!((live.1, test.1), (1, 1), "round {k}: one certificate from each");
            assert!(live.0 + test.0 <= 3, "round {k}: {live:?} {test:?}");
            assert_eq!((live.2, test.2), (1, 1), "round {k}: one account");
        }
    });
}
#[test]
fn it_is_renewed_when_the_authority_wants_it() {
    paused(async {
        let t = Town::new(2, 1, 6).await;
        let all = ENTRY.to_owned()
            + &t.authority()
            + &domain("shop", "shop.example.com")
            + &web("shop.example.com");
        t.w.apply(&all).await;
        t.issued(300, "shop").await;
        let first = t.row("shop").unwrap().good.unwrap();
        t.w.pass(HOUR).await;
        let at = t.row("shop").unwrap().renewal.unwrap().at.unwrap();
        let life = first.until - first.from;
        assert!((first.until - life / 3..=first.until - life / 3 + 2 * DAY).contains(&at));
        t.w.pass(5 * DAY).await;
        let second = t.row("shop").unwrap().good.unwrap();
        assert!(second.version == first.version + 1 && second.from + HOUR >= at.min(first.until - life / 5));
        assert_eq!(
            (t.live.followed(), t.test.count().0),
            (1, 1),
            "no rehearsal, and it says whom it follows"
        );
        // Something has gone wrong there, and all have to renew at once.
        let now = t.w.m.world.now();
        t.live.window(Some((now - 2 * DAY, now - DAY)));
        t.w.pass(DAY + HOUR).await;
        assert!(t.row("shop").unwrap().good.unwrap().version > second.version);
        // It goes on saying so. We do not follow it for ever.
        t.w.pass(6 * DAY).await;
        assert!(t.live.orders().len() <= 6 && t.live.asked().1 == 0, "{:?}", t.live.orders());
        assert!(t.row("shop").unwrap().good.unwrap().until > t.w.m.world.now());
        t.w.fine();
    });
}
#[test]
fn an_authority_that_says_never_is_not_believed() {
    paused(async {
        let t = Town::new(3, 1, 6).await;
        let now = t.w.m.world.now();
        t.live.window(Some((now + 36_500 * DAY, now + 36_501 * DAY)));
        t.w.apply(&(ENTRY.to_owned() + &t.authority() + &domain("shop", "shop.example.com"))).await;
        t.issued(300, "shop").await;
        t.w.pass(DAY * 9 / 2).await;
        assert_eq!(t.live.count().1, 1);
        t.w.pass(DAY / 2).await;
        assert_eq!(t.live.count().1, 2, "at a fifth of the life");
    });
}
#[test]
fn an_authority_that_is_gone() {
    no_answer(13, false);
}
#[test]
fn an_authority_that_is_mad() {
    no_answer(4, true);
}
fn no_answer(seed: u64, mad: bool) {
    paused(async move {
        let t = Town::new(seed, 1, 6).await;
        let all = ENTRY.to_owned()
            + &t.authority()
            + &domain("shop", "shop.example.com")
            + &web("shop.example.com");
        t.w.apply(&all).await;
        t.issued(300, "shop").await;
        t.w.pass(HOUR).await;
        let good = t.row("shop").unwrap().good.unwrap();
        let before = t.live.asked().0;
        for a in [&t.live, &t.test] {
            if mad { a.mad(true) } else { a.away(12 * DAY) }
        }
        // For some hours after it should have been renewed nobody is told, and at a tenth of the life it is urgent.
        let left = |t: &Town| good.until.saturating_sub(t.w.m.world.now());
        let life = good.until - good.from;
        let due = crate::builtin::certificate::renew_at(&t.row("shop").unwrap(), &good);
        assert!(good.until - due >= life / 5);
        t.w.pass(due + crate::builtin::certificate::grace(life) - HOUR - t.w.m.world.now()).await;
        assert_eq!(t.alerts().await, []);
        t.w.pass(2 * HOUR).await;
        let name = format!("certificate:{}/Domain/shop", t.w.core().db.view().path(&target_id()));
        assert_eq!(t.alerts().await, [(name.clone(), false)]);
        t.w.pass(left(&t) - life / 10 + HOUR).await;
        assert_eq!(t.alerts().await, [(name, true)]);
        // Over. It is still better than nobody who answers.
        t.w.pass(3 * DAY).await;
        assert_eq!(t.row("shop").unwrap().good.unwrap(), good);
        t.w.nodes[0]
            .0
            .see(|s| assert_eq!(s.edge.as_ref().unwrap().hosts[0].certificates[0].chain, good.chain));
        assert!(t.status("shop").contains("Expired"), "{}", t.status("shop"));
        let asked = t.live.asked().0 + t.test.asked().0 - before;
        assert!(asked < 200, "{asked} requests in a week");
        if mad {
            t.live.mad(false);
            t.test.mad(false);
        } else {
            t.w.pass(6 * DAY).await;
        }
        t.w.until(14 * 3600, "it is well again", || t.row("shop").unwrap().good.unwrap() != good).await;
        t.w.pass(HOUR).await;
        assert_eq!(t.alerts().await, []);
        assert_eq!(t.live.asked().1, 0, "no limit was met");
    });
}
#[test]
fn somebody_else_answers_or_nobody() {
    paused(async {
        let t = Town::new(5, 1, 90).await;
        t.out.lock().unwrap().stranger = true;
        t.w.apply(&(ENTRY.to_owned() + &t.authority() + &domain("shop", "shop.example.com"))).await;
        sleep_ms(30 * 60_000).await;
        assert!(
            t.w.why("Domain/shop")
                .contains("somebody else answers on port 80 of shop.example.com at 192.0.2.7")
        );
        assert_eq!(t.test.count().0, 1, "the authority was not told to look");
        // It leads here now. Nothing else has to be done.
        t.out.lock().unwrap().stranger = false;
        t.issued(300, "shop").await;
        assert_eq!((t.test.count(), t.live.count()), ((1, 1, 1), (1, 1, 1)));

        // A closed port is seen by the authority only, because it may look different from inside. Four tries are made in
        // the first hour, and then fewer.
        t.out.lock().unwrap().closed = true;
        let all =
            [ENTRY.into(), t.authority(), domain("shop", "shop.example.com"), domain("b", "b.example.com")];
        t.w.apply(&all.concat()).await;
        t.w.pass(3 * DAY).await;
        let tries = t.test.orders().iter().filter(|o| o.0 == "b.example.com").count();
        assert!((6..=14).contains(&tries), "{tries} tries in three days");
        assert_eq!(
            (t.test.asked().1, t.live.count().0),
            (0, 1),
            "no limit met, and the real one was not asked"
        );
        assert!(t.status("b").contains("connection refused"), "{}", t.status("b"));
        t.out.lock().unwrap().closed = false;
        t.issued(13 * 3600, "b").await;
    });
}
#[test]
fn many_names_at_once_take_their_turns() {
    paused(async {
        let t = Town::new(6, 1, 90).await;
        let names: String = (0..25).map(|n| domain(&format!("d{n}"), &format!("d{n}.example.com"))).collect();
        t.w.apply(&(ENTRY.to_owned() + &t.authority() + &names)).await;
        sleep_ms(10 * 60_000).await;
        let waits =
            (0..25).filter(|n| t.w.why(&format!("Domain/d{n}")).contains("orders within an hour")).count();
        assert!(waits >= 15, "{waits} names say that they wait");
        // In the middle of it the core starts again, and counts on.
        let mut t = t;
        t.w.start();
        t.w.until(5 * 3600, "all have one", || t.live.count().1 == 25).await;
        for a in [&t.live, &t.test] {
            let at: Vec<u64> = a.orders().iter().map(|o| o.1).collect();
            assert!(at.iter().all(|s| at.iter().filter(|x| (*s..s + HOUR).contains(x)).count() <= 10));
        }
    });
}
#[test]
fn what_cannot_work_is_refused_in_the_plan() {
    paused(async {
        let t = Town::new(7, 1, 90).await;
        let (a, d) = (t.authority(), domain("shop", "shop.example.com"));
        for (text, says) in [
            (d.clone(), "names Authority/main, which does not exist"),
            (a.replace("agreeToTerms: true", "agreeToTerms: false") + &d, "read the terms of this service"),
            (a.replace("https://acme.test/", "http://acme.test/") + &d, "is no address such as https://"),
            (a.replace("acme-tests.test", "acme.test") + &d, "is the same service"),
            (a.replace("agreeToTerms: true", "agreeToTerms: true, trust: Config/ca") + &d, "Config/ca"),
            (a.clone() + &d.replace("Authority/main", "letsencrypt"), "has to be an Authority"),
            (
                a.clone() + &d.replace("Entry/public", "Service/web") + &web("x.example.com"),
                "has to be an Entry",
            ),
            (a.clone() + &d.replace("visibility: public, ", ""), "only for public names"),
            (
                a.clone() + &d.replace("{from: acme,", "{from: acme, agreeToTerms: true,"),
                "stands in Authority/main",
            ),
        ] {
            let e = t.w.core().apply(&files(&(ENTRY.to_owned() + &text)), "targets/dev").await.map(drop);
            assert!(format!("{e:?}").contains(says), "{says}: {e:?}");
        }
        t.w.apply(&(ENTRY.to_owned() + &a + &d)).await;
        assert_eq!(t.live.count().0, 0);
    });
}
/// What a person brings: made here, and checked by the real rules of the courier.
fn pair(host: &str, days: u64, now: u64) -> (Vec<(String, secrets::Hidden)>, String) {
    let key = rcgen::KeyPair::generate().unwrap();
    let mut p = rcgen::CertificateParams::new(vec![host.to_owned()]).unwrap();
    let at = |ms: u64| time::OffsetDateTime::from_unix_timestamp((ms / 1000) as i64).unwrap();
    (p.not_before, p.not_after) = (at(now - HOUR), at(now + days * DAY));
    let chain = p.self_signed(&key).unwrap().pem();
    let hidden = |t: &str| secrets::Hidden::new(t.as_bytes().to_vec());
    (vec![("tls.crt".into(), hidden(&chain)), ("tls.key".into(), hidden(&key.serialize_pem()))], chain)
}
#[test]
fn a_certificate_that_a_person_brings() {
    paused(async {
        let t = Town::new(8, 2, 90).await;
        let host = "shop.example.com";
        let tls = "---\nkind: Secret\nname: tls\nspec: {source: {import: {keys: [tls.crt, tls.key]}}, access: [{to: Domain/shop}]}\n";
        let d = format!(
            "---\nkind: Domain\nname: shop\nspec: {{dnsName: {host}, visibility: public, to: Entry/public, certificate: {{from: secret, secret: Secret/tls}}}}\n"
        );
        for (text, says) in [
            (d.clone(), "names Secret/tls, which does not exist"),
            (tls.replace("Domain/shop", "Domain/other") + &d, "add `access: [{to: Domain/shop}]`"),
            (tls.replace("tls.crt, tls.key", "tls.crt, tls.key, more") + &d, "no other key"),
            (tls.to_owned() + &d.replace(", secret: Secret/tls", ""), "needs one"),
            (
                tls.to_owned() + &d.replace("from: secret,", "from: secret, agreeToTerms: true,"),
                "only for `from: acme`",
            ),
        ] {
            let e = t.w.core().apply(&files(&(ENTRY.to_owned() + &text)), "targets/dev").await.map(drop);
            assert!(format!("{e:?}").contains(says), "{says}: {e:?}");
        }
        t.w.apply(&(ENTRY.to_owned() + tls + &d + &web(host))).await;
        sleep_ms(60_000).await;
        assert!(t.w.why("Domain/shop").contains("supplied the value yet"), "{}", t.w.why("Domain/shop"));

        let set = async |keys| {
            let q = Request::SetSecret { namespace: "/x".into(), name: "tls".into(), keys };
            t.w.core().ask(q).await.unwrap();
        };
        let serves = |chain: &str| {
            t.w.nodes.iter().all(|n| {
                n.0.see(|s| {
                    let mut all = s.edge.iter().flat_map(|e| &e.hosts).flat_map(|h| &h.certificates);
                    all.any(|c| c.chain == chain && *c.holder() == t.w.object("Domain/shop").id)
                })
            })
        };
        let (keys, first) = pair(host, 32, t.w.m.world.now());
        set(keys).await;
        t.w.until(120, "it is served", || serves(&first)).await;
        t.w.ready(60, "Domain/shop").await;
        // Another name on it: said, and the one before stays.
        set(pair("other.example.com", 400, t.w.m.world.now()).0).await;
        t.w.until(120, "it says why", || t.status("shop").contains("is not for shop.example.com")).await;
        assert!(serves(&first));
        assert_eq!(t.alerts().await, []);
        t.w.pass(3 * DAY).await;
        assert_eq!(t.alerts().await.len(), 1, "a month before the end");
        let (keys, last) = pair(host, 400, t.w.m.world.now());
        set(keys).await;
        t.w.until(120, "the new one", || serves(&last)).await;
        t.w.pass(HOUR).await;
        assert_eq!((t.alerts().await, t.live.asked().0), (vec![], 0));
        t.w.fine();
    });
}
/// A wildcard: proved by a record that is written with a key which only the courier has.
fn zone() -> String {
    format!(
        "---\nkind: Secret\nname: dns\nspec: {{source: {{import: {{keys: [key]}}}}, access: [{{to: Zone/example}}]}}\n---\nkind: Zone\nname: example\nspec: {{dnsName: example.com, rfc2136: {{server: \"{FIRST}\", key: proof, secret: Secret/dns}}}}\n"
    )
}
fn wildcard() -> String {
    domain("all", "\"*.example.com\"").replace("acme,", "acme, zone: Zone/example,")
}
impl Town {
    async fn key(&self, value: &str) {
        self.value("key", value).await;
    }
    async fn value(&self, key: &str, value: &str) {
        let keys = vec![(key.into(), secrets::Hidden::new(value.as_bytes().to_vec()))];
        let q = Request::SetSecret { namespace: "/x".into(), name: "dns".into(), keys };
        self.w.core().ask(q).await.unwrap();
    }
}
const PROOF: &str = "_acme-challenge.example.com";

#[test]
fn a_wildcard_through_a_record_that_does_not_stay() {
    paused(async {
        let t = Town::new(9, 2, 90).await;
        t.out.lock().unwrap().closed = true;
        t.dns.text(PROOF, "of somebody else");
        t.w.apply(&(ENTRY.to_owned() + &t.authority() + &zone() + &wildcard() + &web("a.example.com"))).await;
        // Without the value nothing can be written, and that is said.
        t.w.until(120, "it says why", || t.says("all").contains("supplied the value yet")).await;
        assert_eq!((t.live.count().1, t.dns.changes()), (0, 0));
        // One of the servers is slow to copy. Nobody is asked before it has the record too.
        t.dns.stuck(true);
        t.key(KEY).await;
        t.w.until(900, "it waits for the second server", || t.says("all").contains("ns2.example.net")).await;
        assert_eq!(t.test.count().1, 0);
        t.dns.stuck(false);
        t.issued(900, "all").await;
        t.w.until(300, "it is cleaned up", || t.row("all").unwrap().written.is_empty()).await;
        assert_eq!(t.dns.texts(PROOF), ["of somebody else"]);
        assert_eq!((t.test.count(), t.live.count()), ((1, 1, 1), (1, 1, 1)));
        t.w.ready(120, "Route/web").await;
        let chain = t.row("all").unwrap().good.unwrap().chain;
        for n in &t.w.nodes {
            n.0.see(|s| assert_eq!(s.edge.as_ref().unwrap().hosts[0].certificates[0].chain, chain));
        }
        t.w.fine();
    });
}
#[test]
fn a_restart_leaves_no_record_behind() {
    paused(async {
        for k in 0..24 {
            let mut t = Town::new(200 + k, 1, 90).await;
            let base = ENTRY.to_owned() + &t.authority() + &zone();
            t.w.apply(&(base.clone() + &wildcard())).await;
            t.key(KEY).await;
            sleep_ms(k * 137).await;
            t.w.start();
            // Half of them never get to the end: the name is taken away in the middle.
            if k % 2 == 0 {
                t.issued(900, "all").await;
            }
            t.w.apply(&base).await;
            let gone = || !t.w.core().db.view().of_kind("Domain").iter().any(|o| o.name.as_str() == "all");
            t.w.until(900, "it has gone", gone).await;
            assert_eq!(t.dns.texts(PROOF), [""; 0], "round {k}");
            assert!(t.live.count().1 <= 1 && t.test.count().1 <= 1, "round {k}");
        }
    });
}
#[test]
fn a_name_server_that_refuses_or_is_gone() {
    paused(async {
        let t = Town::new(10, 1, 90).await;
        t.w.apply(&(ENTRY.to_owned() + &t.authority() + &zone() + &wildcard())).await;
        // Another key than the server has.
        t.key("d3Jvbmcgd3Jvbmcgd3Jvbmcgd3Jvbmc=").await;
        t.w.until(900, "it says why", || t.says("all").contains("the key is another one there")).await;
        t.w.pass(DAY).await;
        assert_eq!((t.live.count().1, t.dns.changes()), (0, 0));
        assert!(t.test.count().0 <= 10, "orders in a day: {:?}", t.test.count());
        // The name leads to another zone, for which the key is not good.
        t.dns.cname(PROOF, "x.proofs.example.net");
        t.key(KEY).await;
        t.w.until(DAY / 1000, "it says where", || t.says("all").contains("is a CNAME to x.proofs")).await;
        t.dns.cname(PROOF, PROOF);
        t.w.until(DAY / 1000, "a circle", || t.says("all").contains("leads on and on")).await;
        t.dns.no_cname(PROOF);
        t.issued(DAY / 1000, "all").await;
        // The name server has gone for good, and the name is not wanted any more: it does not hang.
        t.dns.away(true);
        t.w.apply(&(ENTRY.to_owned() + &t.authority() + &zone())).await;
        let gone = || !t.w.core().db.view().of_kind("Domain").iter().any(|o| o.name.as_str() == "all");
        t.w.until(DAY / 1000, "it has gone", gone).await;
    });
}
#[test]
fn a_zone_that_cannot_work_is_refused_in_the_plan() {
    paused(async {
        let t = Town::new(11, 1, 90).await;
        let base = ENTRY.to_owned() + &t.authority();
        let (z, d) = (zone(), wildcard());
        for (text, says) in [
            (d.clone(), "names Zone/example, which does not exist"),
            (z.replace("Zone/example", "Zone/other") + &d, "add `access: [{to: Zone/example}]`"),
            (z.replace("keys: [key]", "keys: [token]") + &d, "keys: [key]"),
            (z.replace(FIRST, "ns1.example.com") + &d, "no address with a port"),
            (z.clone() + &d.replace(" zone: Zone/example,", ""), "Name a `zone`"),
        ] {
            let e = t.w.core().apply(&files(&(base.clone() + &text)), "targets/dev").await.map(drop);
            assert!(format!("{e:?}").contains(says), "{says}: {e:?}");
        }
    });
}
#[test]
fn a_wildcard_through_cloudflare() {
    paused(async {
        let t = Town::new(12, 2, 90).await;
        t.out.lock().unwrap().closed = true;
        let rfc = format!("rfc2136: {{server: \"{FIRST}\", key: proof, secret: Secret/dns}}");
        let flare = format!("cloudflare: {{zone: {FLARE_ZONE}, token: Secret/dns}}");
        let z = zone().replace("keys: [key]", "keys: [token]").replace(&rfc, &flare);
        let base = ENTRY.to_owned() + &t.authority();
        for (text, says) in [
            (z.replace(FLARE_ZONE, &"X".repeat(32)), "no ID of a zone"),
            (z.replace(&flare, &format!("{flare}, {rfc}")), "not both"),
            (z.replace("keys: [token]", "keys: [key]"), "keys: [token]"),
        ] {
            let e =
                t.w.core()
                    .apply(&files(&(base.clone() + &text + &wildcard())), "targets/dev")
                    .await
                    .map(drop);
            assert!(format!("{e:?}").contains(says), "{says}: {e:?}");
        }
        t.w.apply(&(base.clone() + &z + &wildcard())).await;
        // The key of the whole account is not even sent.
        t.value("token", &format!("{}0", "0a".repeat(18))).await;
        t.w.until(900, "it says why", || t.says("all").contains("key of the whole account")).await;
        t.value("token", "of-another-zone").await;
        t.w.until(900, "it says why", || t.says("all").contains("refuses the token")).await;
        assert_eq!(*t.flare.calls.lock().unwrap(), [""; 0]);
        t.value("token", FLARE_TOKEN).await;
        t.issued(DAY / 1000, "all").await;
        t.w.until(300, "it is cleaned up", || t.row("all").unwrap().written.is_empty()).await;
        assert!(t.flare.records.lock().unwrap().is_empty());
        let calls = t.flare.calls.lock().unwrap().clone();
        let n = |m: &str| calls.iter().filter(|c| c.starts_with(m)).count();
        assert_eq!(
            (n("POST"), n("DELETE")),
            (2, 2),
            "one for the rehearsal, one for the real one: {calls:?}"
        );
        assert!(!format!("{:?}", t.w.core().db.view().of_kind("Domain")).contains(FLARE_TOKEN));
    });
}
