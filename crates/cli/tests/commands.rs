//! The real program against a core that answers from a table.
use kermanich_model::{Action, Id, Loss, Object, Origin, PlanLine, State, Value};
use kermanich_proto::client::{Listed, Operation, Plan, Reply, Request, WhyLine};
use kermanich_proto::cluster::{AboutNode, ClusterReply, ClusterRequest, MemberToken, MemberView, NodeView};
use kermanich_proto::node::SessionEvent;
use kermanich_proto::{Fault, wire};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const MARKER: &str = "marker-5d1f09c7-value";

struct Core {
    folder: PathBuf,
    seen: Arc<Mutex<Vec<Request>>>,
    _rt: tokio::runtime::Runtime,
}
impl Drop for Core {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}
fn folder(name: &str) -> PathBuf {
    // Short, because the path of a socket has at most 104 bytes.
    let p = PathBuf::from(format!("/tmp/kerm-cli-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&p);
    std::fs::create_dir_all(&p).unwrap();
    p.canonicalize().unwrap()
}
fn operation() -> Operation {
    Operation {
        id: "op-7f3a".into(),
        object: "Postgres/orders".into(),
        step: "delete".into(),
        plan_hash: "what was shown".into(),
        loses: vec!["the database \u{1b}[2J`orders`, 3 tables".into()],
        state: "waits".into(),
        question: String::new(),
        answers: vec![],
        details: Default::default(),
    }
}
fn object(kind: &str, name: &str, namespace: &str, state: State) -> Listed {
    let o = Object {
        id: Id::fresh(),
        kind: kind.into(),
        definition: format!("core/{kind}@1.0.0"),
        namespace: Id::fresh(),
        name: name.into(),
        owner: None,
        origin: Origin::default(),
        spec: Value::Map(Default::default()),
        spec_version: 1,
        status: Value::Map(Default::default()),
        engine_state: Value::Null,
        state,
        conditions: vec![],
        revision: 7,
        created: 0,
    };
    Listed { object: o, namespace: namespace.into() }
}
fn answer(q: &Request) -> Result<Reply, Fault> {
    let objects = |objects| Ok(Reply::Objects { revision: 7, objects });
    let plan = |lines, waits_for| {
        Ok(Reply::Plan(Plan {
            hash: "h".into(),
            target: "targets/dev".into(),
            lines,
            waits_for,
            notes: vec![],
        }))
    };
    match q {
        Request::Status => {
            let j = serde_json::json!({"installation": "test", "revision": 7, "settled": true, "waits": [
                {"id": "op-7f3a", "object": "Postgres/orders", "namespace": "/shop", "step": "delete", "loses": []}]});
            Ok(Reply::Status(Value::from_json(&j)))
        }
        Request::List { kind, .. } => {
            let all = vec![
                object("Secret", "pay", "/shop", State::Wanted),
                object("Postgres", "orders", "/shop", State::Detached),
                object("Service", "web", "/a", State::Wanted),
                object("Service", "web", "/b", State::Wanted),
            ];
            objects(all.into_iter().filter(|l| kind.as_ref().is_none_or(|k| *k == l.object.kind)).collect())
        }
        Request::Get { label, .. } if label == "Postgres/orders" => {
            objects(vec![object("Postgres", "orders", "/shop", State::Detached)])
        }
        Request::Get { .. } => objects(vec![]),
        Request::Copies { .. } => Ok(Reply::Copies(vec![])),
        Request::Plan { target, .. } => match target.rsplit('/').next() {
            Some("same") => plan(vec![PlanLine::new("Config/a", Action::None)], vec![]),
            Some("loses") => {
                let l = PlanLine { loss: Loss::Data, ..PlanLine::new("Postgres/orders", Action::Delete) };
                plan(vec![l], vec![operation()])
            }
            _ => plan(vec![PlanLine::new("Config/a", Action::Create)], vec![]),
        },
        Request::Operation { id } if id == "q-1" => {
            let state = "Question: what now? Answers: look-again, create-empty".into();
            Ok(Reply::Operation(Box::new(Operation { id: id.clone(), state, ..operation() })))
        }
        Request::Answer { question, choice } if question == "q-1" && choice == "look-again" => {
            Ok(Reply::Done("noted".into()))
        }
        Request::Approval { .. } => {
            let lost = kermanich_proto::approval::Lost {
                object: Id::from_parts(1, 1),
                namespace: "/shop".into(),
                kind: "Postgres".into(),
                name: "orders\u{1b}[1m".into(),
                what: "the database. There will be no backup".into(),
            };
            let c = kermanich_proto::approval::Content {
                installation: "i-1".into(),
                operation: "op-7f3a".into(),
                plan_hash: "p".into(),
                lost: vec![lost],
                not_before: 1,
                not_after: 2,
            };
            Ok(Reply::Approval(c.encode()))
        }
        Request::Operation { .. } => Ok(Reply::Operation(Box::new(operation()))),
        Request::Why { .. } => {
            Ok(Reply::Why(vec![WhyLine { what: "a".into(), cause: "b".into(), next: "c".into() }]))
        }
        Request::SetSecret { .. } | Request::Approve { .. } | Request::Sync { .. } | Request::Run { .. } => {
            Ok(Reply::Done("done".into()))
        }
        Request::Exec { input, .. } => {
            assert_eq!(input, b"");
            Ok(Reply::Session(SessionEvent::Ended { exit_code: Some(42), why: String::new() }))
        }
        Request::Cluster(q) => Ok(Reply::Cluster(cluster(q)?)),
        _ => Err(Fault::new("Nonsense", "not in the table").fix("extend it")),
    }
}
fn cluster(q: &ClusterRequest) -> Result<ClusterReply, Fault> {
    let node = |state: &str| NodeView {
        name: "m2".into(),
        id: "n-2".into(),
        state: state.into(),
        why: "no sign for 30 s".into(),
        since: 1_000_000,
        labels: Default::default(),
        copies: 1,
        cpu_milli: (0, 0),
        memory_bytes: (0, 0),
        address: "100.64.2.1".into(),
        boot: "b-17".into(),
        fingerprint: String::new(),
        left: vec![],
        program: Default::default(),
        processor: "amd64".into(),
    };
    Ok(match q {
        ClusterRequest::Members => {
            let one = |id, name: &str| MemberView {
                name: name.into(),
                id,
                address: "192.0.2.1:14611".into(),
                leads: id == 1,
                votes: true,
                applied: None,
                program: None,
                secrets: None,
            };
            ClusterReply::Members(vec![one(1, "m3"), one(2, "m1"), one(3, "m2")])
        }
        ClusterRequest::AddNode { .. } => ClusterReply::Token("kj1.abc".into()),
        ClusterRequest::Nodes => ClusterReply::Nodes(vec![node("joining")]),
        ClusterRequest::AcceptNode { fingerprint, .. } if fingerprint == "AAAA-BBBB" => {
            ClusterReply::Nodes(vec![node("silent")])
        }
        ClusterRequest::AcceptNode { .. } => {
            return Err(Fault::new("WrongCode", "not the code").fix("look again"));
        }
        ClusterRequest::AddMember { name } => {
            let t = MemberToken { asks: name != "old", ..token(name) };
            ClusterReply::Token(t.write().unwrap())
        }
        ClusterRequest::AboutNode { name } => ClusterReply::About(Box::new(AboutNode {
            node: node(if name == "m9" { "ready" } else { "lost" }),
            heard: Some(1_000_000),
            now: 1_060_000,
            seen: Some(false),
            copies: vec!["StatefulService/db in /shop".into()],
            disks: vec!["Volume/db-data-1 in /shop".into()],
        })),
        ClusterRequest::ConfirmDead { .. } => ClusterReply::Nodes(vec![node("dead")]),
        // A core from before does not know the rest.
        _ => return Err(Fault::new("BadRequest", "unknown variant")),
    })
}
fn token(name: &str) -> MemberToken {
    MemberToken {
        installation: "test".into(),
        name: name.into(),
        secret: "s".into(),
        cores: vec![],
        node: None,
        asks: true,
        mode: String::new(),
    }
}
fn core(name: &str) -> Core {
    let folder = folder(name);
    let rt = tokio::runtime::Runtime::new().unwrap();
    let seen = Arc::new(Mutex::new(vec![]));
    let log = seen.clone();
    let l = {
        let _in = rt.enter();
        tokio::net::UnixListener::bind(folder.join("client.sock")).unwrap()
    };
    rt.spawn(wire::serve(l, move |_, q: Request, _| {
        let a = answer(&q);
        log.lock().unwrap().push(q);
        async move { a }
    }));
    Core { folder, seen, _rt: rt }
}
fn run(sockets: &Path, args: &str, input: Option<&str>) -> Output {
    let mut c = Command::new(env!("CARGO_BIN_EXE_kermanich"));
    c.args(args.split_whitespace()).env("KERMANICH_RUN", sockets).env("RUST_BACKTRACE", "1");
    c.stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() });
    let mut p = c.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    if let Some(i) = input {
        let _ = p.stdin.take().unwrap().write_all(i.as_bytes());
    }
    p.wait_with_output().unwrap()
}
fn out(o: &Output) -> (i32, String, String) {
    let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
    (o.status.code().unwrap(), text(&o.stdout), text(&o.stderr))
}

#[test]
fn commands_and_exit_codes() {
    let c = core("codes");
    for (args, code, want) in [
        ("status", 0, "kermanich approve op-7f3a\n"),
        ("status --json", 0, "\"settled\": true"),
        ("get Postgres/orders -n /shop", 0, "detached"),
        ("get postgres/orders --json", 0, "\"state\": \"detached\""),
        ("get Postgres/other -n shop", 1, "there is no Postgres/other in /shop"),
        ("get Postgres/other", 1, "there is no Postgres/other"),
        ("get Service/web", 1, "exists in /a, /b"),
        ("get service", 0, "Service/web"),
        ("get nothing", 0, "nothing"),
        ("why Postgres/orders", 0, "next: c"),
        ("sync", 0, "done"),
        ("answer q-1 look-again", 0, "noted"),
        ("answer q-1 other", 1, "extend it"),
        ("answer op-7f3a", 1, "kermanich approve op-7f3a"),
        ("cancel op-1", 1, "extend it"),
        ("exec Postgres/orders -- false", 42, ""),
        ("run Postgres/orders", 1, "is no Job"),
        ("history Postgres/orders", 1, "next: extend it"),
        ("plan", 1, "Usage"),
        ("unknown", 1, "unrecognized"),
        ("--help", 0, "Sign that something"),
    ] {
        let (is, stdout, stderr) = out(&run(&c.folder, args, None));
        assert_eq!(is, code, "{args}: {stdout}{stderr}");
        let place = if code == 0 { &stdout } else { &stderr };
        assert!(place.contains(want), "{args}: `{want}` not in {stdout}{stderr}");
    }
    let (code, stdout, _) = out(&run(&c.folder, "answer q-1", None));
    assert!(code == 3 && stdout.contains("Answers: look-again, create-empty"), "{stdout}");
    let ids: std::collections::BTreeSet<_> = (0..3).map(|_| out(&run(&c.folder, "id", None)).1).collect();
    assert!(ids.len() == 3 && ids.iter().all(|i| Id::parse(i.trim()).is_some()));
}

#[test]
fn plan_sends_the_target_and_its_packages() {
    let c = core("plan");
    let repo = c.folder.join("repo");
    for (file, text) in [
        ("targets/new/target.yaml", "namespace: /shop\npackages:\n  - {from: packages/shop}\n"),
        ("targets/same/target.yaml", "namespace: /shop\n"),
        ("targets/loses/target.yaml", "namespace: /shop\n"),
        ("targets/loses/key.pem", MARKER),
        ("packages/shop/a.yaml", "kind: Config\nname: a\n"),
        ("packages/other/b.yaml", "kind: Config\nname: b\n"),
    ] {
        let p = repo.join(file);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    for (t, code) in [("same", 0), ("new", 2), ("loses", 3)] {
        let o = out(&run(&c.folder, &format!("plan {}/targets/{t}", repo.display()), None));
        assert_eq!(o.0, code, "{o:?}");
    }
    let seen = c.seen.lock().unwrap();
    let names = |i: usize| match &seen[i] {
        Request::Plan { files, target } => {
            (target.clone(), files.iter().map(|f| f.0.clone()).collect::<Vec<_>>())
        }
        q => panic!("{q:?}"),
    };
    assert_eq!(
        names(1),
        ("targets/new".into(), vec!["packages/shop/a.yaml".into(), "targets/new/target.yaml".into()])
    );
    // A key that lies there by mistake is not sent.
    assert!(!format!("{:?}", seen[2]).contains(&format!("{:?}", MARKER.as_bytes())));
    drop(seen);
    assert_eq!(out(&run(&c.folder, "plan /nowhere/at/all", None)).0, 1);
}

#[test]
fn a_secret_value_goes_to_the_core_and_nowhere_else() {
    let c = core("secret");
    let line = format!("{MARKER}\n");
    let o = run(&c.folder, "secret set Secret/pay --key token", Some(&line));
    let mut all = format!("{o:?}");
    assert!(o.status.success(), "{all}");
    {
        let seen = c.seen.lock().unwrap();
        let Some(Request::SetSecret { namespace, name, keys }) = seen.last() else { panic!("{seen:?}") };
        assert_eq!((namespace.as_str(), name.as_str(), keys[0].0.as_str()), ("/shop", "pay", "token"));
        assert_eq!(keys[0].1.reveal(), MARKER.as_bytes(), "without the line break of `echo`");
        all += &format!("{seen:?}");
    }
    for (args, input) in [
        ("secret set Secret/pay --key token", ""),
        ("secret set Secret/pay --key token", "\n"),
        ("secret set Secret/pay --key a --key b", &line),
        ("secret set Postgres/orders --key a", &line),
        ("secret set Secret/pay --key token --value x", &line),
        ("--json secret set Secret/pay --key token", &"x".repeat(70 << 10)),
    ] {
        let o = run(&c.folder, args, Some(input));
        assert_eq!(o.status.code(), Some(1), "{args}");
        all += &format!("{o:?}");
    }
    let sent = c.seen.lock().unwrap().iter().filter(|q| matches!(q, Request::SetSecret { .. })).count();
    assert_eq!(sent, 1, "an empty or wrong value must not replace a good one");
    // Also with the core gone.
    std::fs::remove_file(c.folder.join("client.sock")).unwrap();
    let o = run(&c.folder, "secret set Secret/pay -n /shop --key token", Some(&line));
    assert_eq!(o.status.code(), Some(1));
    all += &format!("{o:?}");
    assert!(!all.contains(MARKER) && !all.contains(&format!("{:?}", MARKER.as_bytes())));
}

/// With a terminal as its input, on which `typed` is written.
fn run_at_a_terminal(sockets: &Path, args: &str, typed: &str) -> Output {
    use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};
    let person = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY).unwrap();
    grantpt(&person).and_then(|()| unlockpt(&person)).unwrap();
    let there = ptsname(&person, vec![]).unwrap().into_string().unwrap();
    let there = std::fs::File::options().read(true).write(true).open(there).unwrap();
    let mut c = Command::new(env!("CARGO_BIN_EXE_kermanich"));
    c.args(args.split_whitespace()).env("KERMANICH_RUN", sockets).stdin(there);
    let p = c.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    std::fs::File::from(person.try_clone().unwrap()).write_all(typed.as_bytes()).unwrap();
    p.wait_with_output().unwrap()
}
#[test]
fn members_are_in_the_order_of_their_names() {
    let c = core("members");
    let (code, text, stderr) = out(&run(&c.folder, "member list", None));
    let at = |n: &str| text.find(n).unwrap_or_else(|| panic!("{n} is not in {text}"));
    assert!(code == 0 && at("m1") < at("m2") && at("m2") < at("m3"), "{text}{stderr}");
    let (_, text, _) = out(&run(&c.folder, "member list --json", None));
    let all: serde_json::Value = serde_json::from_str(&text).unwrap();
    let names: Vec<&str> = all.as_array().unwrap().iter().map(|m| m["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["m1", "m2", "m3"]);
}
#[test]
fn one_more_member_is_one_command() {
    let c = core("add");
    // Nobody is here who could type a code, so it ends and says what the second half is.
    let (code, text, stderr) = out(&run(&c.folder, "member add m4", None));
    assert_eq!(code, 0, "{stderr}");
    assert!(text.contains("  sudo kermanich setup --join kc1."), "{text}");
    assert!(text.contains("  sudo kermanich member accept m4 <the code>"), "{text}");
    assert!(!text.contains("kit"), "{text}");
    // An installation from before can only do it with a file.
    let (_, text, _) = out(&run(&c.folder, "member add old", None));
    assert!(text.contains("member kit") && text.contains("--kit <file>"), "{text}");
    let (code, _, stderr) = out(&run(&c.folder, "member accept m4 AAAA-BBBB-CCCC-DDDD", None));
    assert!(code == 1 && stderr.contains("older than this program"), "{stderr}");
}
#[test]
fn a_machine_for_programs_is_one_command_and_one_code() {
    let c = core("node");
    let (code, text, stderr) = out(&run(&c.folder, "node add m2", None));
    assert!(code == 0 && text.contains("  sudo kermanich setup --join kj1.abc"), "{text}{stderr}");
    assert!(text.contains("  kermanich node accept m2 <the code>"), "{text}");
    let (code, text, stderr) = out(&run_at_a_terminal(&c.folder, "node add m2", "nonsense\nAAAA-BBBB\n"));
    assert!(code == 0 && text.contains("m2 is taken in"), "{text}{stderr}");
    assert!(stderr.contains("m2 asks to join") && stderr.contains("not the code: look again"), "{stderr}");
    let (code, _, stderr) = out(&run_at_a_terminal(&c.folder, "node add m2", "a\nb\nc\nAAAA-BBBB\n"));
    assert!(code == 1 && !stderr.contains("taken in"), "three times: {stderr}");
    // The list says who asks, and gives no line that lets a machine in unseen.
    let (_, text, _) = out(&run(&c.folder, "node list", None));
    assert!(text.contains("m2: asks to join: kermanich node accept m2 <the code"), "{text}");
}
#[test]
fn a_person_types_the_name_of_a_dead_machine() {
    let c = core("dead");
    let sent = || {
        c.seen.lock().unwrap().iter().find_map(|q| match q {
            Request::Cluster(ClusterRequest::ConfirmDead { name, boot, reason }) => {
                Some((name.clone(), boot.clone(), reason.clone()))
            }
            _ => None,
        })
    };
    let (code, _, stderr) = out(&run(&c.folder, "node confirm-dead m2", Some("m2\nreason\n")));
    assert!(code == 1 && stderr.contains("nobody is here") && stderr.contains("--boot"), "{stderr}");
    let (code, _, stderr) = out(&run(&c.folder, "node confirm-dead m2 --boot b-17", None));
    assert!(code == 1 && stderr.contains("--why"), "{stderr}");
    for typed in ["m1\n", "yes\n", "\n", "m2\n\n"] {
        let (code, _, stderr) = out(&run_at_a_terminal(&c.folder, "node confirm-dead m2", typed));
        assert!(code == 1 && stderr.contains("nothing was done"), "{typed:?}: {stderr}");
    }
    let (code, _, stderr) = out(&run_at_a_terminal(&c.folder, "node confirm-dead m9", "m9\nburnt\n"));
    assert!(code == 1 && stderr.contains("still hears it"), "{stderr}");
    assert_eq!(sent(), None);

    let (code, _, stderr) = out(&run_at_a_terminal(&c.folder, "node confirm-dead m2", "m2\nit burnt\n"));
    assert_eq!(code, 0, "{stderr}");
    for w in ["b-17", "Volume/db-data-1", "StatefulService/db", "WARNING: it was heard 60 seconds ago"] {
        assert!(stderr.contains(w), "{w}: {stderr}");
    }
    assert_eq!(sent(), Some(("m2".into(), "b-17".into(), "it burnt".into())));
    // For scripts nothing has changed.
    let (code, _, stderr) = out(&run(&c.folder, "node confirm-dead m2 --boot b-17 --why burnt", None));
    assert_eq!(code, 0, "{stderr}");
}
#[test]
fn approve_shows_what_is_signed_and_wants_a_person() {
    let c = core("approve");
    let sent = || c.seen.lock().unwrap().iter().any(|q| matches!(q, Request::Approve { .. }));
    let key = c.folder.join("key");
    let made = Command::new("ssh-keygen").args(["-q", "-t", "ed25519", "-N", "", "-f"]).arg(&key).status();
    assert!(made.unwrap().success());
    let key = key.display().to_string();
    let (code, _, stderr) = out(&run(&c.folder, &format!("approve op-7f3a --key {key}"), Some("orders\n")));
    assert!(code == 1 && stderr.contains("nobody is here") && !sent(), "{stderr}");
    // The core answers with something else than what was asked for.
    let (code, _, stderr) = out(&run(&c.folder, &format!("approve op-0 --yes --key {key}"), None));
    assert!(code == 1 && stderr.contains("gave op-7f3a instead") && !sent(), "{stderr}");

    let (code, _, stderr) = out(&run(&c.folder, &format!("approve op-7f3a --yes --key {key}"), None));
    assert_eq!(code, 0, "{stderr}");
    assert!(stderr.contains("the database") && stderr.contains("Postgres/orders"), "{stderr}");
    assert!(!stderr.contains('\u{1b}'));
    let last = || {
        let seen = c.seen.lock().unwrap();
        let Some(Request::Approve { content, signature }) = seen.last() else { panic!("{seen:?}") };
        kermanich_sign::verify(content, kermanich_proto::approval::NAMESPACE, signature).unwrap().line()
    };
    let public = std::fs::read_to_string(key.clone() + ".pub").unwrap();
    assert!(public.starts_with(&last()));

    // The key on another machine: print, sign there, bring the signature back.
    let (_, content, _) = out(&run(&c.folder, "approve op-7f3a --print", None));
    let content = content.trim();
    let away = folder("approve-away");
    let (code, signature, stderr) = out(&run(&away, &format!("sign {content} --yes --key {key}"), None));
    assert!(code == 0 && stderr.contains("Postgres/orders"), "{stderr}");
    let o = out(&run(&c.folder, &format!("approve op-7f3a --content {content}"), Some(&signature)));
    assert_eq!(o.0, 0, "{o:?}");
    assert!(public.starts_with(&last()));
    let cut = &content[..content.len() - 4];
    assert_eq!(out(&run(&away, &format!("sign {cut} --yes --key {key}"), None)).0, 1);
}

#[test]
fn errors_are_quick_when_the_core_is_away_or_hangs() {
    let f = folder("away");
    let timed = |args: &str| {
        let t = Instant::now();
        let (code, _, stderr) = out(&run(&f, args, None));
        assert!(code == 1 && t.elapsed() < Duration::from_secs(2), "{args}: {code} after {:?}", t.elapsed());
        stderr
    };
    for a in ["status", "get", "sync", "why Service/x", "logs Service/x -n /a", "approve op-1 --yes"] {
        let e = timed(a);
        assert!(e.contains("next: systemctl status kermanich-core"), "{a}: {e}");
    }
    let _hangs = std::os::unix::net::UnixListener::bind(f.join("client.sock")).unwrap();
    assert!(timed("status").contains("did not answer"));
    std::fs::remove_dir_all(&f).unwrap();
}

#[test]
fn fmt_changes_all_or_nothing() {
    let f = folder("fmt");
    let (a, b) = (f.join("a.yaml"), f.join("b.yaml"));
    std::fs::write(&a, "# why\nspec: {values: {x:   1}}\nname: a\nkind: Config\n").unwrap();
    std::fs::write(&b, "kind: [\n").unwrap();
    let arg = format!("fmt {}", f.display());
    let (code, _, stderr) = out(&run(&f, &arg, None));
    assert!(code == 1 && stderr.contains("b.yaml:"), "{stderr}");
    assert!(std::fs::read_to_string(&a).unwrap().contains("x:   1"));
    std::fs::remove_file(&b).unwrap();
    assert_eq!(out(&run(&f, &format!("{arg} --check"), None)).0, 1);
    assert_eq!(out(&run(&f, &arg, None)).0, 0);
    let text = std::fs::read_to_string(&a).unwrap();
    assert!(text.starts_with("# why\nkind: Config\nname: a\n"), "{text}");
    assert_eq!(out(&run(&f, &format!("{arg} --check"), None)).0, 0);
    std::fs::remove_dir_all(&f).unwrap();
}

/// Through a key: `status` says first where it was asked, and a change says it before it is done.
#[test]
fn everybody_sees_which_installation_a_command_goes_to() {
    use kermanich_proto::{
        join::{CoreAt, JoinToken},
        tls::{Answerer, Purpose, SecretKey},
    };
    let c = core("place");
    let (key, socket) = (SecretKey::fresh(), c.folder.join("client.sock"));
    let answerer = Answerer::new(&key, &[Purpose::Person]).unwrap();
    let l = c._rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
    let address = l.local_addr().unwrap();
    c._rt.spawn(async move {
        while let Ok((tcp, _)) = l.accept().await {
            let (answerer, socket) = (answerer.clone(), socket.clone());
            tokio::spawn(async move {
                let mut far = answerer.accept(tcp).await.unwrap().0;
                let mut near = tokio::net::UnixStream::connect(&socket).await.unwrap();
                let _ = tokio::io::copy_bidirectional(&mut far, &mut near).await;
            });
        }
    });
    let home = c.folder.join("home");
    std::fs::create_dir(&home).unwrap();
    SecretKey::load_or_create(&home.join("key")).unwrap();
    let cores = vec![CoreAt { address, key: key.public() }];
    let token = JoinToken { cores, name: String::new(), secret: String::new() }.write().unwrap();
    std::fs::write(home.join("cores"), token).unwrap();
    let far = |args: &str| {
        let mut p = Command::new(env!("CARGO_BIN_EXE_kermanich"));
        p.args(args.split_whitespace()).env("KERMANICH_REMOTE", &home).env_remove("KERMANICH_RUN");
        out(&p.stdin(Stdio::null()).output().unwrap())
    };
    if Path::new("/run/kermanich").exists() {
        return eprintln!("NOT CHECKED: this machine has an installation of its own");
    }
    let place = format!("{address}, with the key in {}", home.display());
    let (code, stdout, stderr) = far("status");
    assert!(code == 0 && stdout.starts_with(&format!("Asked: {place}\n")), "{stdout}{stderr}");
    let goes = format!("This goes to the installation `test`: {place}\n");
    assert!(far("cancel op-7f3a").2.starts_with(&goes), "{}", far("cancel op-7f3a").2);
    // Looking needs no warning, and a program that reads JSON gets nothing else.
    assert_eq!(far("get Service").2, "");
    assert!(!far("--json cancel op-7f3a").2.contains("This goes"));
    // On the machine itself everybody knows.
    let (_, stdout, _) = out(&run(&c.folder, "status", None));
    assert!(stdout.starts_with("Asked: this machine ("), "{stdout}");
    assert!(!out(&run(&c.folder, "cancel op-7f3a", None)).2.contains("This goes"));
}

/// The tab key: names come from the core, and a core that is away or hangs is never felt.
#[test]
fn names_are_completed_from_the_core() {
    let c = core("tab");
    let tab = |sockets: &Path, words: &[&str]| {
        let mut p = Command::new(env!("CARGO_BIN_EXE_kermanich"));
        p.args(["__complete", "words"]).args(words).env("KERMANICH_RUN", sockets);
        p.env_remove("KERMANICH_NAMESPACE").stdin(Stdio::null());
        let (code, stdout, stderr) = out(&p.output().unwrap());
        assert!(code == 0 && stderr.is_empty(), "{stderr}");
        stdout
    };
    assert_eq!(tab(&c.folder, &["why", "Postg"]), "Postgres/orders\t/shop\n:end\n");
    // In two namespaces, and offered once.
    assert_eq!(tab(&c.folder, &["logs", "service/w"]), "service/web\t/a\n:end\n");
    assert_eq!(tab(&c.folder, &["secret", "set", ""]), "Secret/pay\t/shop\n:end\n");
    assert_eq!(tab(&c.folder, &["get", "-n", "/s"]), "/shop\t\n:end\n");
    assert_eq!(tab(&c.folder, &["approve", ""]), "op-7f3a\tdelete Postgres/orders\n:end\n");
    assert_eq!(tab(&c.folder, &["node", "accept", ""]), "m2\tjoining\n:end\n");
    let away = folder("tab-away");
    assert_eq!(tab(&away, &["why", ""]), ":end\n");
    let _hangs = std::os::unix::net::UnixListener::bind(away.join("client.sock")).unwrap();
    let began = Instant::now();
    assert_eq!(tab(&away, &["why", ""]), ":end\n");
    assert!(began.elapsed() < Duration::from_secs(4), "{:?}", began.elapsed());
    let _ = std::fs::remove_dir_all(away);
}
