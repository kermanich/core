//! The program itself with a disk, a Git repository and real sockets.
mod child;
use kermanich_model::Value;
use kermanich_proto::{
    client::{Reply, Request},
    node::{FromNode, Hello, PROTOCOL, ToNode},
    wire::{self, Link},
};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::Duration,
};

struct Program(Child);
impl Drop for Program {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
fn git(dir: &Path, args: &[&str]) {
    let who = ["-c", "user.name=t", "-c", "user.email=t@example.invalid", "-c", "commit.gpgsign=false"];
    let mut c = Command::new("git");
    c.current_dir(dir).env("GIT_CONFIG_GLOBAL", "/dev/null").args(who).args(args).stdout(Stdio::null());
    assert!(c.status().unwrap().success(), "{args:?}");
}
fn start(root: &Path) -> Program {
    let mut c = Command::new(env!("CARGO_BIN_EXE_kermanich-core"));
    c.env("KERMANICH_RUN", root.join("run"))
        .env("KERMANICH_DATA", root.join("data"))
        .env("KERMANICH_ETC", root.join("etc"));
    Program(child::ends_with_us(&mut c).spawn().unwrap())
}
async fn ask(root: &Path, r: Request) -> Result<Reply, kermanich_proto::Fault> {
    for _ in 0..100 {
        match wire::call(&root.join("run/client.sock"), &r).await {
            Err(f) if f.code == "Unreachable" => tokio::time::sleep(Duration::from_millis(100)).await,
            r => return r,
        }
    }
    panic!("the core does not answer");
}
async fn status(root: &Path) -> Value {
    let Ok(Reply::Status(v)) = ask(root, Request::Status).await else { panic!() };
    v
}

#[tokio::test]
async fn from_git_to_a_node_and_back_after_a_kill() {
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("start");
    let _ = fs::remove_dir_all(&root);
    for d in ["run/engines", "data", "etc", "repo/targets/dev"] {
        fs::create_dir_all(root.join(d)).unwrap();
    }
    fs::write(root.join("data/new-store"), "").unwrap();
    let repo = root.join("repo");
    fs::write(root.join("etc/installation.yaml"), "installation: e2e\ncell: a1\n").unwrap();
    let sources = format!("sources:\n  - repository: file://{}\n    folders: [targets]\n", repo.display());
    fs::write(root.join("etc/sources.yaml"), sources).unwrap();
    let files = [
        (
            "target.yaml",
            "target: 01k9x3m7q2v8r4t6w0y1z5abcd\ninstallation: e2e\nnamespace: /shop\n".to_owned(),
        ),
        (
            "app.yaml",
            format!(
                "kind: Service\nname: app\nspec:\n  pod:\n    containers:\n      main:\n        image: r.example/a@sha256:{}\n        resources: {{cpu: 100m, memory: 64Mi}}\n",
                "a".repeat(64)
            ),
        ),
    ];
    files.iter().for_each(|(n, t)| fs::write(repo.join("targets/dev").join(n), t).unwrap());
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-qm", "one"]);

    let first = start(&root);
    let synced = ask(&root, Request::Sync { target: None }).await;
    assert!(matches!(&synced, Ok(Reply::Done(t)) if t.contains("Applied")), "{synced:?}");
    let hello = || Hello {
        node: kermanich_model::Id::from_parts(1, 1),
        name: "here".into(),
        boot: "b".into(),
        agent_version: "0".into(),
        protocol_min: PROTOCOL,
        protocol_max: PROTOCOL,
        platform: "linux/arm64".into(),
        kernel: "7".into(),
        cpu_milli: 4000,
        memory_bytes: 8 << 30,
        slots: 10,
        address: [100, 96, 0, 1].into(),
        key: None,
        features: vec![],
        tunnel_key: String::new(),
        endpoint: None,
        packet_size: 0,
        whole: None,
        closed: false,
        program: Default::default(),
        hardware: String::new(),
        networks: vec![],
        macs: vec![],
        locked: String::new(),
        mode: String::new(),
        unknown: vec![],
    };
    let assigned = async || {
        let s = tokio::net::UnixStream::connect(root.join("run/node.sock")).await.unwrap();
        let mut l: Link<FromNode, ToNode> = Link::new(s);
        l.out.send(FromNode::Hello(hello())).await.unwrap();
        l.out.send(FromNode::Holding(vec![])).await.unwrap();
        loop {
            let m = tokio::time::timeout(Duration::from_secs(20), l.inn.recv()).await.unwrap();
            if let ToNode::Assign(a) = m.expect("the core keeps talking") {
                return a.copy;
            }
        }
    };
    let copy = assigned().await;
    let mode = |p: &str| fs::metadata(root.join(p)).unwrap().permissions().mode() & 0o777;
    assert_eq!((mode("run/client.sock"), mode("run/node.sock")), (0o660, 0o600));
    assert_eq!(mode("data/placements.cbor") & 0o040, 0o040, "the courier reads it as a member of the group");
    let before = status(&root).await;
    assert_eq!(before.get("objects.total"), Some(&Value::Int(1)));
    assert!(fs::metadata(root.join("data/placements.cbor")).is_ok());

    drop(first); // SIGKILL
    let _second = start(&root);
    status(&root).await;
    assert_eq!(assigned().await, copy, "the same copy, not a new one");
}
