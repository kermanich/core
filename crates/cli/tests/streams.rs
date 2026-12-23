//! `logs` of a whole service and `connect`, with the real program against a small core.
use kermanich_model::Value;
use kermanich_proto::{
    client::{Input, Reply, Request},
    node::SessionEvent,
    wire,
};
use std::{
    io::{BufRead, BufReader, Read, Write},
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

struct Core {
    folder: PathBuf,
    /// Copies that there are now.
    copies: Arc<AtomicUsize>,
    _rt: tokio::runtime::Runtime,
}
impl Drop for Core {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}
fn core(name: &str) -> Core {
    let folder = PathBuf::from(format!("/tmp/kerm-st-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(&folder).unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let copies = Arc::new(AtomicUsize::new(2));
    let l = {
        let _in = rt.enter();
        tokio::net::UnixListener::bind(folder.join("client.sock")).unwrap()
    };
    let n = copies.clone();
    rt.spawn(wire::serve_talk(l, move |_, q: Request, early, mut more| {
        let n = n.load(Ordering::Relaxed);
        async move {
            let output = |t: &str, at| {
                Reply::Session(SessionEvent::Output { error: false, bytes: t.as_bytes().to_vec(), at })
            };
            let end = Ok(Reply::Session(SessionEvent::Ended { exit_code: Some(0), why: String::new() }));
            match q {
                Request::Copies { .. } => {
                    let one = |i| {
                        let id = format!("01k9x3m7q2v8r4t6w0y1z5{i:04}");
                        Value::map([("id", id.as_str().into()), ("state", "Running".into())])
                    };
                    Ok(Reply::Copies((0..n).map(one).collect()))
                }
                Request::Logs { copy: Some(c), follow, .. } => {
                    let i: u64 = c[c.len() - 1..].parse().unwrap();
                    // One line in two pieces, and the times of the copies interlock.
                    early.send(output(&format!("first of {i}\nsec"), 10 + i)).await;
                    early.send(output(&format!("ond of {i}\n"), 20 + i)).await;
                    if follow {
                        std::future::pending::<()>().await;
                    }
                    end
                }
                Request::Connect { look: true, .. } => Ok(Reply::Text("5432".into())),
                Request::Connect { .. } => {
                    while let Some(Input::Bytes(b)) = more.recv().await {
                        let up = String::from_utf8(b).unwrap().to_uppercase();
                        early.send(output(&up, 0)).await;
                    }
                    early.send(output("bye", 0)).await;
                    end
                }
                q => panic!("{q:?}"),
            }
        }
    }));
    Core { folder, copies, _rt: rt }
}
struct Running(Child);
impl Drop for Running {
    fn drop(&mut self) {
        let _ = (self.0.kill(), self.0.wait());
    }
}
fn start(c: &Core, args: &str) -> Running {
    let mut p = Command::new(env!("CARGO_BIN_EXE_kermanich"));
    p.args(args.split(' ')).env("KERMANICH_RUN", &c.folder).stdin(Stdio::null());
    Running(p.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap())
}

#[test]
fn logs_of_all_copies_in_the_order_of_time() {
    let c = core("logs");
    let mut p = start(&c, "logs Service/shop -n /shop");
    let mut t = String::new();
    p.0.stdout.take().unwrap().read_to_string(&mut t).unwrap();
    assert_eq!(t, "50000  first of 0\n50001  first of 1\n50000  second of 0\n50001  second of 1\n");
    assert!(p.0.wait().unwrap().success());
    c.copies.store(1, Ordering::Relaxed);
    let mut p = start(&c, "logs Service/shop -n /shop");
    t.clear();
    p.0.stdout.take().unwrap().read_to_string(&mut t).unwrap();
    assert_eq!(t, "first of 0\nsecond of 0\n", "one copy needs no name");
    c.copies.store(0, Ordering::Relaxed);
    let mut p = start(&c, "logs Service/shop -n /shop");
    t.clear();
    p.0.stderr.take().unwrap().read_to_string(&mut t).unwrap();
    assert!(!p.0.wait().unwrap().success() && t.contains("kermanich why Service/shop"), "{t}");
}

#[test]
fn a_copy_that_starts_later_is_followed_too() {
    let c = core("follow");
    let mut p = start(&c, "logs Service/shop -n /shop --follow");
    let mut l = BufReader::new(p.0.stdout.take().unwrap()).lines().map(Result::unwrap);
    let first: Vec<_> = l.by_ref().take(4).collect();
    assert!(first.iter().any(|l| l == "50001  second of 1"), "{first:?}");
    c.copies.store(3, Ordering::Relaxed);
    assert_eq!(l.next().unwrap(), "50002  first of 2");
}

#[test]
fn a_port_of_this_computer_leads_to_a_copy() {
    let c = core("connect");
    let mut p = start(&c, "connect Postgres/shop -n /shop --for 1h");
    let mut at = String::new();
    BufReader::new(p.0.stdout.take().unwrap()).read_line(&mut at).unwrap();
    assert!(at.starts_with("127.0.0.1:"), "{at}");
    for _ in 0..2 {
        let mut s = std::net::TcpStream::connect(at.trim()).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        s.write_all(b"hello").unwrap();
        let mut b = [0; 5];
        s.read_exact(&mut b).unwrap();
        assert_eq!(&b, b"HELLO");
        // Nothing more to say, and still an answer.
        s.shutdown(std::net::Shutdown::Write).unwrap();
        let mut rest = String::new();
        s.read_to_string(&mut rest).unwrap();
        assert_eq!(rest, "bye");
    }
}

#[test]
fn a_socket_is_for_one_person_and_goes_away() {
    let c = core("socket");
    let file = c.folder.join("mine");
    let mut p = start(&c, &format!("connect Postgres/shop -n /shop --for 2s --socket {}", file.display()));
    let mut at = String::new();
    BufReader::new(p.0.stdout.take().unwrap()).read_line(&mut at).unwrap();
    assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
    let mut s = std::os::unix::net::UnixStream::connect(&file).unwrap();
    s.write_all(b"x").unwrap();
    s.read_exact(&mut [0]).unwrap();
    // The time ends it, also with somebody inside.
    assert!(p.0.wait().unwrap().success());
    assert!(!file.exists());
    let mut p = start(&c, "connect Postgres/shop -n /shop --for 13h");
    assert!(!p.0.wait().unwrap().success());
}
