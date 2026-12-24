//! The simulated world in real time behind a real socket, so that the web console can be driven
//! against the real core without machines, a cloud or images.
//!
//! `LIVE=<folder> cargo test -p kermanich-control live -- --ignored --nocapture`
//! It serves `<folder>/client.sock` and follows orders in `<folder>/orders`, one per line.
use super::{node::FakeNode, shop::Postgres, *};
use crate::{loss, sources::Found, world::sleep_ms};
use kermanich_proto::{
    client::Input,
    cluster::{ClusterReply, ClusterRequest, MemberView, Role},
    node::CoreAt,
    tls::SecretKey,
    wire,
};
use kermanich_sim::{Cloud, Faults};
use std::path::{Path, PathBuf};

const MEMBERS: [&str; 3] = ["alpha", "beta", "gamma"];

struct Live {
    m: Machine,
    core: Core,
    nodes: Vec<(FakeNode, JoinSet<()>, JoinSet<()>)>,
    net: Arc<Mutex<BTreeSet<Id>>>,
    dir: PathBuf,
    commits: usize,
}
impl Live {
    fn repo(&self) -> PathBuf {
        self.dir.join("repo")
    }
    /// What the folder holds now, as if it had been committed.
    async fn commit(&mut self) -> Result<Reply, Fault> {
        self.commits += 1;
        let mut files = Tree::new();
        read(&self.repo(), &self.repo(), &mut files);
        let mut targets: Vec<String> =
            files.keys().filter_map(|k| k.strip_suffix("/target.yaml").map(str::to_owned)).collect();
        targets.sort();
        for folder in targets {
            let found = match load(&files, &folder) {
                Ok(l) => Found::Loaded(Box::new(l)),
                Err(e) => {
                    Found::Broken(vec![kermanich_file::FileError { file: folder.clone(), line: 1, what: e }])
                }
            };
            let seen = format!("{:08x}{}", self.commits * 0x0135_79bd, "c".repeat(32));
            let repository = "https://git.example/shop.git".into();
            self.m.sources.0.lock().unwrap().push(Look { repository, folder, seen, found });
        }
        self.core.ask(Request::Sync { target: None }).await
    }
    fn connect(&mut self, i: usize) {
        self.nodes[i].2 = self.nodes[i].0.connect(self.core.links.clone());
    }
    async fn order(&mut self, line: &str) -> String {
        let words: Vec<&str> = line.split_whitespace().collect();
        let at = |w: &str| w.parse::<usize>().unwrap_or(1) - 1;
        match words[..] {
            ["commit"] => format!("{:?}", self.commit().await.map(drop)),
            ["node"] => {
                let n = self.nodes.len() as u8 + 1;
                let (node, life) = FakeNode::numbered(&self.m, n, Some(self.net.clone()));
                node.state.lock().unwrap().counts_all = true;
                self.nodes.push((node, life, JoinSet::new()));
                self.connect(self.nodes.len() - 1);
                "joined".into()
            }
            ["cut", n] => {
                self.nodes[at(n)].2 = JoinSet::new();
                "cut".into()
            }
            ["off", n] => {
                let i = at(n);
                self.nodes[i].2 = JoinSet::new();
                self.net.lock().unwrap().remove(&self.nodes[i].0.id);
                self.nodes[i].0.state.lock().unwrap().off = true;
                "off".into()
            }
            ["on", n] => {
                let i = at(n);
                if self.nodes[i].0.see(|s| s.off) {
                    self.nodes[i].0.boot(self.m.world.now());
                }
                self.net.lock().unwrap().insert(self.nodes[i].0.id.clone());
                self.connect(i);
                "on".into()
            }
            // The proxies stop counting, or count again.
            ["numbers", x] => {
                self.nodes.iter().for_each(|n| n.0.state.lock().unwrap().no_numbers = x == "off");
                x.into()
            }
            // As a person does it on another machine, with the key that exists only in these tests.
            ["sign", content] => {
                let byte = |i: usize| u8::from_str_radix(content.get(i..i + 2)?, 16).ok();
                let Some(b) = (0..content.len()).step_by(2).map(byte).collect::<Option<Vec<u8>>>() else {
                    return "write it in hex".into();
                };
                let name = kermanich_proto::approval::NAMESPACE;
                let signed = kermanich_sign::sign(&b, name, &approver_key());
                std::fs::write(self.dir.join("signature"), signed).unwrap();
                "signed".into()
            }
            // A person with a narrow role, to see what the pages say to them.
            ["role", person, role, namespace] => {
                let Some((_, role)) = Role::ALL.iter().find(|r| r.0 == role) else {
                    return "no such role".into();
                };
                let mut tx = self.core.db.tx("root");
                let old = self.core.db.view().row::<crate::people::GrantRow>(&format!("{person}{namespace}"));
                tx.put(crate::people::GrantRow {
                    rev: old.map_or(0, |g| g.rev),
                    person: person.into(),
                    namespace: namespace.into(),
                    role: *role,
                    by: "root".into(),
                    since: tx.now,
                });
                format!("{:?}", self.core.db.commit(tx).await.map(|_| ()))
            }
            _ => format!("unknown order {line}"),
        }
    }
}
fn read(root: &Path, at: &Path, out: &mut Tree) {
    for e in std::fs::read_dir(at).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() {
            read(root, &p, out);
        } else if let Ok(b) = std::fs::read(&p) {
            out.insert(p.strip_prefix(root).unwrap().to_str().unwrap().to_owned(), b);
        }
    }
}

async fn answer(
    api: Arc<Api>,
    leads: Arc<AtomicU64>,
    q: Request,
    early: wire::Early<Reply>,
    more: mpsc::Receiver<Input>,
) -> Result<Reply, Fault> {
    // As the doors of the real program do it.
    let (who, q) = match q {
        Request::As { person, request } => (format!("{person} (ui)"), *request),
        q => ("kermanich-ui".into(), q),
    };
    // Members of the store are the business of the server, which is not here.
    let lead = leads.load(Relaxed) as usize;
    let members = || {
        let one = |(i, n): (usize, &&str)| MemberView {
            name: (*n).into(),
            id: i as u64 + 1,
            address: format!("10.0.0.{}:14611", i + 1),
            leads: i == lead,
            votes: true,
            applied: Some((api.db().view().revision() - u64::from(i != lead), 120)),
            program: None,
            secrets: None,
        };
        Ok(Reply::Cluster(ClusterReply::Members(MEMBERS.iter().enumerate().map(one).collect())))
    };
    match &q {
        Request::Cluster(ClusterRequest::Members) => return members(),
        Request::Cluster(ClusterRequest::HandOver) => {
            leads.store((lead as u64 + 1) % 3, Relaxed);
            return members();
        }
        Request::Cluster(ClusterRequest::HandOverTo { name, plan }) => {
            let to = MEMBERS.iter().position(|m| m == name).unwrap_or(lead);
            if !plan {
                leads.store(to as u64, Relaxed);
            }
            let (before, now) = (MEMBERS[lead].into(), MEMBERS[to].into());
            return Ok(Reply::Cluster(ClusterReply::Lead { before, now }));
        }
        _ => {}
    }
    let (tx, mut rx) = mpsc::channel(16);
    let work = api.talk(&who, q, &tx, more);
    tokio::pin!(work);
    loop {
        tokio::select! {
            biased;
            Some(r) = rx.recv() => if !early.send(r).await { return Ok(Reply::Done(String::new())) },
            r = &mut work => {
                while let Ok(r) = rx.try_recv() {
                    early.send(r).await;
                }
                return r;
            }
        }
    }
}

#[test]
#[ignore = "runs until its folder has a file `stop`"]
fn live() {
    let dir = PathBuf::from(std::env::var("LIVE").expect("LIVE names a folder"));
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(3).enable_all().build().unwrap();
    rt.block_on(async {
        let now = World::real().now();
        let mut m = Machine::new(7);
        m.world = World::simulated(now, 7);
        m.engines = vec![("postgres", Arc::new(Postgres::default()))];
        let cloud = Cloud::new(7, Faults::NONE);
        m.engines.push(("sim", Arc::new(cloud)));
        let core = m.run();
        let mut l = Live { m, core, nodes: vec![], net: Arc::default(), dir: dir.clone(), commits: 0 };
        let (db, live) = (l.core.db.clone(), l.core.links.nodes.clone());
        live.set_cores(vec![CoreAt {
            address: "10.0.0.1:14610".parse().unwrap(),
            key: SecretKey::fresh().public(),
        }]);
        l.core.tasks.spawn(async move { drop(loss::watch(db, live).await) });
        for _ in 0..4 {
            l.order("node").await;
        }
        let ann = kermanich_proto::approval::Approver {
            name: "ann".into(),
            key: kermanich_sign::Public::from_key(&approver_key()).line(),
            namespaces: vec!["/".into()],
            hardware: false,
        };
        l.core.api.add_approver("root", ann).await.unwrap();
        let socket = dir.join("client.sock");
        let _ = std::fs::remove_file(&socket);
        let listen = tokio::net::UnixListener::bind(&socket).unwrap();
        let (api, leads) = (l.core.api.clone(), Arc::new(AtomicU64::new(0)));
        tokio::spawn(wire::serve_talk::<Request, Input, Reply, _, _>(listen, move |_, q, e, more| {
            answer(api.clone(), leads.clone(), q, e, more)
        }));
        println!("live: {}", socket.display());
        let mut done = 0;
        while !dir.join("stop").exists() {
            sleep_ms(200).await;
            let all = std::fs::read_to_string(dir.join("orders")).unwrap_or_default();
            for line in all.lines().skip(done) {
                done += 1;
                println!("live: {line}: {}", l.order(line).await);
            }
        }
    });
}
