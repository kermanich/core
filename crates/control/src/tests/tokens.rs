//! Who gets a token, and how the key that signs them is changed.
use super::{
    cluster::{World4, files, program},
    *,
};
use crate::world::sleep_ms;
use kermanich_proto::cluster::{ClusterReply, ClusterRequest, IssuerView, Role};
use std::sync::atomic::Ordering;

const AT: &str = "https://id.example.com/prod";
const HOUR: u64 = 3_600_000;

async fn ask(c: &Core, who: &str, q: ClusterRequest) -> Result<IssuerView, Fault> {
    let (tx, _rx) = mpsc::channel(16);
    match c.api.answer(who, Request::Cluster(q), &tx).await? {
        Reply::Cluster(ClusterReply::Issuer(i)) => Ok(i),
        x => panic!("{x:?}"),
    }
}
fn set(address: &str, replace: bool) -> ClusterRequest {
    ClusterRequest::SetIssuer { address: address.into(), replace }
}
fn publish(m: &Machine, i: &IssuerView) {
    let all = i.files.iter().map(|(p, t)| (format!("{}/{p}", i.address), t.clone()));
    *m.published.0.lock().unwrap() = all.collect();
}
fn code<T: std::fmt::Debug>(r: Result<T, Fault>) -> String {
    r.unwrap_err().code
}
fn with(identity: &str) -> String {
    program("Service", "a", "a", "").replace("  pod:\n", &format!("  pod:\n    identity: {identity}\n"))
}
const TOKEN: &str = "{tokens: [{audience: sts.amazonaws.com, file: aws}]}";

#[test]
fn a_copy_gets_tokens_only_for_the_audiences_of_its_files() {
    paused(async {
        let w = World4::new(71, 1).await;
        let refused = async |y: &str| match w.core().apply(&files(y), "targets/dev").await {
            Err(e) => Fault::from(e).text,
            Ok(_) => panic!("it was accepted"),
        };
        let text = refused(&with(TOKEN)).await;
        assert!(text.contains("kermanich identity issuer"), "{text}");
        assert_eq!(ask(w.core(), "root", ClusterRequest::Issuer).await.unwrap().address, "");
        ask(w.core(), "root", set(AT, false)).await.unwrap();
        for (bad, why) in [
            ("{tokens: [{audience: a, file: tls.key}]}", "twice"),
            ("{tokens: [{audience: a, file: x}, {audience: b, file: x}]}", "twice"),
            ("{tokens: [{audience: a, file: ../x}]}", "a name in /run/identity"),
            ("{tokens: [{audience: a, file: ..now}]}", "a name in /run/identity"),
            ("{tokens: [{audience: \"\", file: x}]}", "visible"),
            ("{tokens: [{audience: a b, file: x}]}", "visible"),
        ] {
            let text = refused(&with(bad)).await;
            assert!(text.contains(why), "{bad}: {text}");
        }
        w.apply(&(with(TOKEN) + &program("Service", "b", "b", ""))).await;
        w.ready(120, "Service/a").await;
        w.ready(120, "Service/b").await;
        let p = w.core().links.placements.now();
        assert_eq!(p.tokens.as_ref().map(|t| (t.address.as_str(), t.key)), Some((AT, 1)));
        assert_eq!(p.copies.len(), 1, "a program that did not ask is not in the table");
        let c = &p.copies[0];
        assert_eq!(c.identity, Some(w.object("Service/a").id));
        assert_eq!(
            (c.audiences.as_slice(), c.workload.as_str()),
            (&["sts.amazonaws.com".to_owned()][..], "/x/Service/a")
        );
        // The node gets the files, and an agent that does not know them would refuse.
        let a = w.nodes[0].0.see(|s| s.copies.values().map(|c| c.a.clone()).find(|a| !a.tokens.is_empty()));
        let a = a.expect("an assignment with a token");
        assert!(a.needs.contains(&"tokens".to_owned()) && !a.certificate);
        // Another audience is another version of the program.
        let before = p.copies[0].copy.clone();
        w.apply(&(with(&TOKEN.replace("sts.amazonaws.com", "other")) + &program("Service", "b", "b", "")))
            .await;
        w.until(120, "the other audience", || {
            let l = w.core().links.placements.now().copies;
            l.len() == 1 && l[0].audiences == ["other"] && l[0].copy != before
        })
        .await;
        // While copies have tokens, the address does not change by mistake.
        assert_eq!(code(ask(w.core(), "root", set("https://b.example.com", false)).await), "InUse");
        ask(w.core(), "root", set("https://b.example.com", true)).await.unwrap();
        w.until(10, "the table follows", || {
            w.core().links.placements.now().tokens.is_some_and(|t| t.address == "https://b.example.com")
        })
        .await;
    });
}

#[test]
fn a_key_is_changed_without_a_token_that_nobody_can_check() {
    paused(async {
        let m = Machine::new(72);
        let c = m.run();
        let ask = async |q| {
            m.courier.now.store(m.world.now(), Ordering::SeqCst);
            ask(&c, "root", q).await
        };
        let sign = |version, now| ClusterRequest::UseIssuerKey { version, now };
        let drop_old = |now| ClusterRequest::DropIssuerKeys { now };
        for q in [ClusterRequest::NewIssuerKey, sign(1, false), drop_old(false)] {
            assert_eq!(code(ask(q).await), "NoIssuer");
        }
        assert_eq!(code(ask(set("http://a.b", false)).await), "BadAddress");
        let i = ask(set(AT, false)).await.unwrap();
        assert!(i.wrong.as_ref().unwrap().contains("404"), "{i:?}");
        assert_eq!(i.files[0].0, ".well-known/openid-configuration");
        publish(&m, &i);
        assert_eq!(ask(ClusterRequest::Issuer).await.unwrap().wrong, None);

        // The new key is public first. Nothing is signed with it, and there is only one at a time.
        let i = ask(ClusterRequest::NewIssuerKey).await.unwrap();
        assert_eq!(i.keys.iter().map(|k| (k.version, k.signs)).collect::<Vec<_>>(), [(1, true), (2, false)]);
        assert!(i.files[1].1.contains("id1") && i.files[1].1.contains("id2"));
        assert_eq!(code(ask(ClusterRequest::NewIssuerKey).await), "Exists");
        assert_eq!(code(ask(sign(2, false)).await), "TooEarly");
        assert_eq!(code(ask(sign(3, true)).await), "NotFound");
        sleep_ms(49 * HOUR).await;
        assert_eq!(code(ask(sign(2, false)).await), "NotPublished", "outside there is only the old one");
        publish(&m, &i);
        let i = ask(sign(2, false)).await.unwrap();
        assert!(i.keys[1].signs && i.keys.len() == 2);
        assert_eq!(crate::issuer::signs(&c.db.view()).unwrap().key, 2);

        // The old one goes when its last token has ended.
        assert_eq!(code(ask(drop_old(false)).await), "TooEarly");
        sleep_ms(2 * HOUR).await;
        let i = ask(drop_old(false)).await.unwrap();
        assert_eq!(i.keys.iter().map(|k| k.version).collect::<Vec<_>>(), [2]);
        assert!(i.wrong.is_some(), "the files outside still have the old key");

        // Only an owner of the whole installation decides here.
        let grant = |person: &str, namespace: &str, role| {
            Request::Cluster(ClusterRequest::Grant {
                person: person.into(),
                namespace: namespace.into(),
                role,
            })
        };
        for (who, at, role) in
            [("ann", "/", Role::Owner), ("ops", "/", Role::Operator), ("eve", "/x", Role::Owner)]
        {
            let (tx, _rx) = mpsc::channel(16);
            c.api.answer("root", grant(who, at, role), &tx).await.unwrap();
        }
        for who in ["ops", "eve"] {
            for q in [set(AT, false), ClusterRequest::NewIssuerKey, sign(2, true), drop_old(true)] {
                assert_eq!(code(super::tokens::ask(&c, who, q).await), "NotAllowed", "{who}");
            }
        }
        super::tokens::ask(&c, "ann", ClusterRequest::Issuer).await.unwrap();

        // After a theft nothing waits.
        ask(ClusterRequest::NewIssuerKey).await.unwrap();
        ask(sign(3, true)).await.unwrap();
        assert_eq!(ask(drop_old(true)).await.unwrap().keys.len(), 1);
    });
}

/// A core of the release before could lead, and it would not know the table.
#[test]
fn nothing_about_tokens_before_the_upgrade_is_finished() {
    paused(async {
        let mut m = Machine::new(73);
        m.store = MemoryStore::default();
        let c = m.run();
        assert_eq!(code(ask(&c, "root", set(AT, false)).await), "UpgradeNotFinished");
        let e = c.apply(&files(&with(TOKEN)), "targets/dev").await.map(|_| ()).unwrap_err();
        let text = Fault::from(e).text;
        assert!(text.contains("kermanich upgrade finish"), "{text}");
        // What the release before did works.
        c.apply(&files(&with("{certificate: true}")), "targets/dev").await.unwrap();
    });
}
