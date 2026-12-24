//! `member retire` with the real program against a small core: the lead moves in the middle, and the answer is lost.
use kermanich_proto::{
    Fault,
    client::{Input, Reply, Request},
    cluster::{ClusterReply, ClusterRequest, MemberView},
    wire,
};
use std::{path::PathBuf, process::Command, sync::Arc, time::Duration};
use tokio::sync::Mutex;

/// `left`: who is in the list after the order.
fn retire(test: &str, left: &'static [&'static str]) -> (bool, String) {
    let folder = PathBuf::from(format!("/tmp/kerm-re-{test}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(&folder).unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let l = {
        let _in = rt.enter();
        tokio::net::UnixListener::bind(folder.join("client.sock")).unwrap()
    };
    let lists = Arc::new(Mutex::new(0));
    rt.spawn(wire::serve_talk(l, move |_, q: Request, _, _: tokio::sync::mpsc::Receiver<Input>| {
        let lists = lists.clone();
        async move {
            let mut n = lists.lock().await;
            match q {
                Request::Cluster(ClusterRequest::RetireMember { name }) => {
                    assert_eq!((name.as_str(), *n), ("m3", 1), "it looks where they are before it orders");
                    Err(Fault::new("Interrupted", "m2 leads now, and the order was cut off"))
                }
                Request::Cluster(ClusterRequest::Members) => {
                    *n += 1;
                    // For a moment nobody leads. That list is old, and must not count.
                    let (all, leads): (&[&str], _) = match *n {
                        1 => (&["m1", "m2", "m3"], "m1"),
                        2 => (&["m1", "m2", "m3"], ""),
                        _ => (left, "m2"),
                    };
                    let one = |name: &&str| MemberView {
                        name: (*name).into(),
                        id: name[1..].parse().unwrap(),
                        address: format!("192.0.2.{}:14611", &name[1..]),
                        leads: *name == leads,
                        votes: true,
                        applied: None,
                        program: None,
                        secrets: None,
                    };
                    Ok(Reply::Cluster(ClusterReply::Members(all.iter().map(one).collect())))
                }
                q => panic!("{q:?}"),
            }
        }
    }));
    let mut c = Command::new(env!("CARGO_BIN_EXE_kermanich"));
    let o = c.args(["member", "retire", "m3"]).env("KERMANICH_RUN", &folder).output().unwrap();
    let _ = std::fs::remove_dir_all(&folder);
    rt.shutdown_timeout(Duration::from_secs(1));
    (o.status.success(), String::from_utf8_lossy(&o.stderr).into_owned())
}
#[test]
fn a_lost_answer_says_whether_the_member_is_out() {
    let (ok, t) = retire("out", &["m1", "m2"]);
    assert!(!ok && t.contains("m3 is out of the store already. m2 leads now"), "{t}");
    assert!(t.contains("kermanich member retire 192.0.2.3"), "OpenBao was not asked: {t}");
    let (ok, t) = retire("in", &["m1", "m2", "m3"]);
    assert!(!ok && t.contains("m3 is still a member. m2 leads now"), "{t}");
    assert!(t.contains("kermanich member retire m3"), "{t}");
}
