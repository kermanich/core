//! What `kermanich init` writes is right, and a real installation plans it.
use super::*;
use crate::{
    check,
    starter::{Starter, Wish, files},
};
use kermanich_model::Action;

fn wish(starter: Starter, installation: &str) -> Wish {
    Wish {
        starter,
        installation: installation.into(),
        name: "shop".into(),
        host: Some("shop.example.com".into()),
        image: Some(format!("ghcr.io/kermanich/hello@sha256:{}", "a".repeat(64))),
        account: Some(("123456789012".into(), "eu-north-1".into())),
    }
}
#[test]
fn every_starter_passes_check() {
    for (name, s, _) in Starter::ALL {
        let f = files(&wish(s, "dev"), &target_id()).unwrap();
        let c = check::target("targets/dev", &mut |_| Ok(f.clone()));
        assert!(c.problems.is_empty() && c.objects >= 2, "{name}: {c:#?}");
    }
    // Nobody applies files that name no image.
    let f = files(&Wish { image: None, ..wish(Starter::Service, "dev") }, &target_id()).unwrap();
    let c = check::target("targets/dev", &mut |_| Ok(f.clone()));
    assert!(c.problems.len() == 1 && c.problems[0].text.contains("names no image yet"), "{c:#?}");
    let bad = Wish { name: "My Shop".into(), ..wish(Starter::Service, "dev") };
    assert!(files(&bad, &target_id()).unwrap_err().contains("`My Shop` is no name"));
}

#[test]
fn every_starter_is_planned_and_applied_by_an_installation() {
    use kermanich_proto::cluster::{ClusterRequest, Share, ShareOf};
    paused(async {
        for (n, (name, s, _)) in Starter::ALL.into_iter().enumerate() {
            let w = super::cluster::World4::new(60 + n as u64, 2).await;
            let share =
                |of, name: &str| Share { of, name: name.into(), namespace: "/shop".into(), manage: false };
            let (tx, _rx) = mpsc::channel(16);
            let give = Request::Cluster(ClusterRequest::Share(share(ShareOf::Account, "123456789012")));
            w.core().api.answer("root", give, &tx).await.unwrap();
            let f: Tree = files(&wish(s, "e2e"), &target_id()).unwrap().into_iter().collect();
            let l = load(&f, "targets/e2e").unwrap();
            let p = w.core().planner.plan(&l, &from("targets/e2e")).await;
            let p = p.unwrap_or_else(|e| panic!("{name}: {}", Fault::from(e).text));
            let made = |label: &str| p.lines.iter().any(|l| l.object == label && l.action == Action::Create);
            assert!(made("Service/shop") && made("Route/shop"), "{name}: {:#?}", p.lines);
            assert_eq!(made("Postgres/shop"), s == Starter::Database, "{name}");
            assert_eq!(made("Bucket/shop-files"), s == Starter::Aws, "{name}");
            w.core().apply(&f, "targets/e2e").await.unwrap_or_else(|e| panic!("{name}: {e:?}"));
            if s == Starter::Service {
                w.ready(120, "Service/shop").await;
            }
        }
    });
}
