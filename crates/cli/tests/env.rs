//! `env run` and `env serve` with the real program against a small core with one pool.
use kermanich_model::Value;
use kermanich_proto::{
    Fault,
    client::{Input, Plan, Reply, Request},
    env::{EnvReply, EnvRequest, EnvView, PoolView, Taken},
    node::SessionEvent,
    secrets::Hidden,
    wire,
};
use serde_json::Value as Json;
use std::{
    io::{BufRead, BufReader, Read, Write},
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

struct Core {
    folder: PathBuf,
    /// What happened, in its order.
    seen: Arc<Mutex<Vec<String>>>,
    _rt: tokio::runtime::Runtime,
}
impl Drop for Core {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}
fn env() -> EnvView {
    EnvView {
        name: "shop-1".into(),
        namespace: "/test/shop-1".into(),
        stage: "Ready".into(),
        since: 0,
        commit: "c".into(),
        holder: "ann".into(),
        until: 0,
        patches: 0,
        kept: false,
        why: String::new(),
        keeper: String::new(),
        bytes: 0,
    }
}
fn core(name: &str) -> Core {
    let folder = PathBuf::from(format!("/tmp/kerm-env-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(&folder).unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let seen = Arc::new(Mutex::new(vec![]));
    let l = {
        let _in = rt.enter();
        tokio::net::UnixListener::bind(folder.join("client.sock")).unwrap()
    };
    let log = seen.clone();
    rt.spawn(wire::serve_talk(l, move |_, q: Request, early, mut more| {
        let log = log.clone();
        async move {
            let say = |t: &str| log.lock().unwrap().push(t.to_owned());
            let has = || Ok(Reply::Env(EnvReply::Taken(Taken::Has(env()))));
            match q {
                Request::Env(EnvRequest::Pools { .. }) => Ok(Reply::Env(EnvReply::Pools(vec![pool()]))),
                Request::Env(EnvRequest::Take { for_ms, .. }) => {
                    say(&format!("take for {}m", for_ms / 60_000));
                    has()
                }
                Request::Env(EnvRequest::Patch { what, .. }) => {
                    say("patch");
                    assert!(format!("{what:?}").contains("/test/shop-1"), "{what:?}");
                    if format!("{what:?}").contains("wrong") {
                        return Err(Fault::new("BadSpec", "there is no field wrong"));
                    }
                    let (hash, target) = ("h".into(), "targets/test".into());
                    Ok(Reply::Plan(Plan { hash, target, lines: vec![], waits_for: vec![], notes: vec![] }))
                }
                Request::Env(EnvRequest::Reset { environment, give: true }) => {
                    let first = !log.lock().unwrap().iter().any(|s| s.starts_with("give"));
                    say(&format!("give {environment}"));
                    // Another member takes the lead just now.
                    if first { Err(Fault::new("NotLeader", "ask another one")) } else { has() }
                }
                Request::Connect { look: true, namespace, label, port, .. } => {
                    say(&format!("connect {namespace} {label} {port:?}"));
                    Ok(Reply::Text("8080".into()))
                }
                Request::Connect { .. } => {
                    let Some(Input::Bytes(b)) = more.recv().await else { panic!("no words") };
                    let bytes = String::from_utf8(b).unwrap().to_uppercase().into_bytes();
                    early.send(Reply::Session(SessionEvent::Output { error: false, bytes, at: 0 })).await;
                    Ok(Reply::Session(SessionEvent::Ended { exit_code: Some(0), why: String::new() }))
                }
                Request::Env(EnvRequest::Reset { give: false, .. }) => {
                    say("reset");
                    has()
                }
                Request::Env(EnvRequest::Secret { namespace, label, key }) => {
                    assert_eq!((&*namespace, &*label, &*key), ("/test/shop-1", "Secret/word", "word"));
                    Ok(Reply::Env(EnvReply::Secret(Hidden::new(b"open sesame".to_vec()))))
                }
                Request::Copies { .. } => {
                    let (id, state) = ("01k9x3m7q2v8r4t6w0y1z50001".into(), "Running".into());
                    Ok(Reply::Copies(vec![Value::map([("id", id), ("state", state)])]))
                }
                Request::Logs { follow: false, .. } => {
                    let bytes = b"it began\n".to_vec();
                    early.send(Reply::Session(SessionEvent::Output { error: false, bytes, at: 1 })).await;
                    Ok(Reply::Session(SessionEvent::Ended { exit_code: Some(0), why: String::new() }))
                }
                q => panic!("{q:?}"),
            }
        }
    }));
    Core { folder, seen, _rt: rt }
}
fn start(c: &Core, args: &[&str]) -> Child {
    let mut p = Command::new(env!("CARGO_BIN_EXE_kermanich"));
    p.args(["env", "run"]).args(args).env("KERMANICH_RUN", &c.folder).stdin(Stdio::null());
    p.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap()
}
fn end(p: Child) -> (i32, String, String) {
    let o = p.wait_with_output().unwrap();
    let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
    (o.status.code().expect("it ends by itself"), text(&o.stdout), text(&o.stderr))
}
impl Core {
    fn seen(&self) -> Vec<String> {
        std::mem::take(&mut self.seen.lock().unwrap())
    }
}

#[test]
fn a_command_gets_an_environment_and_its_exit_code_is_passed_on() {
    let c = core("code");
    let script = r#"
        echo "$KERMANICH_ENV $KERMANICH_NAMESPACE $1"
        exec 3<>/dev/tcp/${KERMANICH_SERVICE_WEB_8080%:*}/${KERMANICH_SERVICE_WEB_8080#*:}
        echo hello >&3; head -1 <&3; exit 7"#;
    let args = ["shop", "--patch", "Service/web:copies=2", "--connect", "Service/web:8080", "--"];
    let (code, out, err) = end(start(&c, &[&args[..], &["bash", "-c", script, "x", "--one"]].concat()));
    assert_eq!((code, out.as_str()), (7, "/test/shop-1 /test/shop-1 --one\nHELLO\n"), "{err}");
    let give = "give /test/shop-1";
    let want = ["take for 10m", "patch", "connect /test/shop-1 Service/web Some(8080)", give, give];
    assert_eq!(c.seen(), want);
}
#[test]
fn it_is_given_back_whatever_happens() {
    let c = core("whatever");
    let given = |what: &str| {
        let l = c.seen();
        assert!(l.last().is_some_and(|s| s.starts_with("give")), "{what}: {l:?}");
    };
    let (code, _, err) = end(start(&c, &["shop", "--", "no-such-command"]));
    assert!(code != 0 && err.contains("no-such-command"), "{code} {err}");
    given("no command");
    let (code, out, err) = end(start(&c, &["shop", "--patch", "Service/web:wrong=1", "--", "echo", "ran"]));
    assert!(code != 0 && out.is_empty() && err.contains("no field wrong"), "{code} {out} {err}");
    given("no patch");
    assert_eq!(end(start(&c, &["shop", "--", "sh", "-c", "kill -9 $$"])).0, 137);
    given("killed");
    // Nothing is taken for a command line that cannot work.
    assert_ne!(end(start(&c, &["shop", "--connect", "web", "--", "true"])).0, 0);
    assert_eq!(c.seen(), Vec::<String>::new());
}
#[test]
fn a_ci_that_ends_the_job_gets_it_back() {
    let c = core("ci");
    // One that ends in order, and one that does not want to.
    let good = "trap 'echo bye; exit 3' INT TERM HUP; echo runs; while :; do sleep 0.1; done";
    let stubborn = "trap '' INT TERM HUP; echo runs; while :; do sleep 0.1; done";
    for (script, signals, wants) in [
        (good, &["TERM"][..], (3, "bye\n")),
        (good, &["INT"], (3, "bye\n")),
        (good, &["HUP"], (3, "bye\n")),
        (stubborn, &["INT", "TERM"], (137, "")),
    ] {
        let mut p = start(&c, &["shop", "--", "bash", "-c", script]);
        let mut b = [0; 5];
        p.stdout.as_mut().unwrap().read_exact(&mut b).unwrap();
        for s in signals {
            let ok = Command::new("kill").args([&format!("-{s}"), &p.id().to_string()]).status().unwrap();
            assert!(ok.success());
            std::thread::sleep(Duration::from_millis(300));
        }
        let began = Instant::now();
        let (code, out, err) = end(p);
        assert_eq!((code, out.as_str()), wants, "{signals:?}: {err}");
        assert!(began.elapsed() < Duration::from_secs(10));
        assert!(c.seen().last().unwrap().starts_with("give"), "{signals:?}");
    }
}

/// What the libraries of all languages are tested with too: `sdk/env/talk.jsonl`.
#[test]
fn the_libraries_and_the_program_mean_the_same() {
    let c = core("talk");
    let mut p = serve(&c);
    let (mut to, mut from) = (p.stdin.take().unwrap(), BufReader::new(p.stdout.take().unwrap()).lines());
    let talk = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../sdk/env/talk.jsonl");
    for (id, line) in std::fs::read_to_string(talk).unwrap().lines().enumerate() {
        let mut one: Json = serde_json::from_str(line).unwrap();
        let mut ask = one["ask"].take();
        ask["id"] = id.into();
        writeln!(to, "{ask}").unwrap();
        let mut is: Json = serde_json::from_str(&from.next().unwrap().unwrap()).unwrap();
        assert_eq!(is["id"], id, "{line}");
        // What is different each time.
        for k in ["port", "version"] {
            if one["is"][k] == "*" {
                assert!(!is["is"][k].take().is_null(), "{line}");
                one["is"][k].take();
            }
        }
        assert_eq!((&is["is"], &is["error"]), (&one["is"], &one["error"]), "{line}");
    }
    // A question that it does not know has an answer too.
    for (q, id) in [(r#"{"id": 77, "call": "fly"}"#, Json::from(77)), ("no json", Json::Null)] {
        writeln!(to, "{q}").unwrap();
        let is: Json = serde_json::from_str(&from.next().unwrap().unwrap()).unwrap();
        assert_eq!((&is["id"], &is["error"]["code"]), (&id, &"BadRequest".into()), "{is}");
    }
    drop(to);
    assert!(p.wait().unwrap().success());
}
/// The library has no part in it: its process is killed and can say nothing more.
#[test]
fn a_test_that_is_killed_gives_everything_back() {
    let c = core("dead");
    let back = || {
        for _ in 0..100 {
            if c.seen.lock().unwrap().iter().filter(|s| s.starts_with("give")).count() == 2 {
                return c.seen();
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        panic!("it was not given back: {:?}", c.seen());
    };
    let script = r#"
import os, subprocess, sys
p = subprocess.Popen([sys.argv[1], "env", "serve"], stdin=subprocess.PIPE, stdout=subprocess.PIPE)
p.stdin.write(b'{"id": 1, "call": "take", "pool": "shop"}\n'); p.stdin.flush()
print(p.stdout.readline(), flush=True)
os.kill(os.getpid(), 9)"#;
    let o = Command::new("python3")
        .args(["-I", "-c", script, env!("CARGO_BIN_EXE_kermanich")])
        .env("KERMANICH_RUN", &c.folder)
        .output()
        .unwrap();
    assert!(o.status.code().is_none(), "it was killed");
    assert!(String::from_utf8_lossy(&o.stdout).contains("/test/shop-1"), "{o:?}");
    assert_eq!(back()[0], "take for 10m");
    // Somebody ends the program itself.
    let mut p = serve(&c);
    p.stdin.as_mut().unwrap().write_all(b"{\"id\": 1, \"call\": \"take\", \"pool\": \"shop\"}\n").unwrap();
    let mut b = [0; 1];
    p.stdout.as_mut().unwrap().read_exact(&mut b).unwrap();
    for (signal, goes_on) in [("INT", true), ("TERM", false)] {
        let ok = Command::new("kill").args([&format!("-{signal}"), &p.id().to_string()]).status().unwrap();
        assert!(ok.success());
        std::thread::sleep(Duration::from_millis(300));
        let given = c.seen.lock().unwrap().iter().any(|s| s.starts_with("give"));
        assert_eq!(given, !goes_on, "{signal}");
    }
    back();
    assert!(p.wait().unwrap().success());
}
fn serve(c: &Core) -> Child {
    let mut p = Command::new(env!("CARGO_BIN_EXE_kermanich"));
    p.args(["env", "serve"]).env("KERMANICH_RUN", &c.folder);
    p.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::inherit()).spawn().unwrap()
}
fn pool() -> PoolView {
    PoolView {
        namespace: "/test".into(),
        name: "shop".into(),
        of: "/test/shop".into(),
        capture: "seeded".into(),
        ready: 1,
        most: 2,
        environments: vec![],
        waiting: vec![],
        trouble: String::new(),
    }
}
