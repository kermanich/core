//! `member hand-over --to`, with the real program against a small core: what a person reads, also when the answer is
//! lost because the lead has moved.
use kermanich_proto::{
    Fault,
    client::{Input, Reply, Request},
    cluster::{ClusterReply, ClusterRequest, MemberView},
    wire,
};
use std::{path::PathBuf, process::Command, sync::Arc, time::Duration};
use tokio::sync::Mutex;

/// `answer` is what the order gets, and `after` who leads then.
fn hand_over(name: &str, args: &str, answer: Result<(&str, &str), Fault>, after: &str) -> (bool, String) {
    let folder = PathBuf::from(format!("/tmp/kerm-le-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(&folder).unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let l = {
        let _in = rt.enter();
        tokio::net::UnixListener::bind(folder.join("client.sock")).unwrap()
    };
    let lead = |(before, now): (&str, &str)| ClusterReply::Lead { before: before.into(), now: now.into() };
    let answer = answer.map(|x| Reply::Cluster(lead(x)));
    let after = after.to_owned();
    // The first two lists come while nobody leads.
    let lists = Arc::new(Mutex::new(0));
    rt.spawn(wire::serve_talk(l, move |_, q: Request, _, _: tokio::sync::mpsc::Receiver<Input>| {
        let (answer, after, lists) = (answer.clone(), after.clone(), lists.clone());
        async move {
            match q {
                Request::Cluster(ClusterRequest::HandOverTo { name, .. }) => {
                    assert_eq!(name, "m2");
                    answer
                }
                Request::Cluster(ClusterRequest::Members) => {
                    let mut n = lists.lock().await;
                    *n += 1;
                    let one = |name: &str| MemberView {
                        name: name.into(),
                        id: 1,
                        address: String::new(),
                        leads: *n > 2 && name == after,
                        votes: true,
                        applied: None,
                        program: None,
                        secrets: None,
                    };
                    Ok(Reply::Cluster(ClusterReply::Members(["m1", "m2", "m3"].map(one).into())))
                }
                q => panic!("{q:?}"),
            }
        }
    }));
    let mut c = Command::new(env!("CARGO_BIN_EXE_kermanich"));
    c.args(["member", "hand-over"]).args(args.split(' ')).env("KERMANICH_RUN", &folder);
    let o = c.output().unwrap();
    let _ = std::fs::remove_dir_all(&folder);
    rt.shutdown_timeout(Duration::from_secs(1));
    (
        o.status.success(),
        String::from_utf8_lossy(&o.stdout).into_owned() + &String::from_utf8_lossy(&o.stderr),
    )
}

#[test]
fn a_person_reads_who_leads() {
    let (ok, t) = hand_over("goes", "--to m2", Ok(("m1", "m2")), "m2");
    assert!(ok && t == "m2 leads now. Before it was m1\n", "{t}");
    let (ok, t) = hand_over("there", "--to m2", Ok(("m2", "m2")), "m2");
    assert!(ok && t == "m2 leads already. Nothing was changed\n", "{t}");
    let (ok, t) = hand_over("plan", "--to m2 --plan", Ok(("m1", "m2")), "m1");
    assert!(
        ok && t.starts_with("m2 can take the lead over from m1.") && t.contains("Nothing was changed"),
        "{t}"
    );
    let refused = Err(Fault::new("Refused", "m2 does not answer"));
    let (ok, t) = hand_over("no", "--to m2", refused, "m1");
    assert!(!ok && t.contains("m2 does not answer"), "{t}");
}
#[test]
fn a_lost_answer_is_looked_up() {
    let lost = || Err(Fault::new("Interrupted", "another member leads now"));
    let (ok, t) = hand_over("lost", "--to m2", lost(), "m2");
    assert!(ok && t == "m2 leads now\n", "{t}");
    let (ok, t) = hand_over("other", "--to m2", lost(), "m3");
    assert!(!ok && t.contains("m2 did not take over. m3 leads now"), "{t}");
    // A plan has nothing to look up.
    let (ok, t) = hand_over("look", "--to m2 --plan", lost(), "m2");
    assert!(!ok && t.contains("another member leads now"), "{t}");
}
