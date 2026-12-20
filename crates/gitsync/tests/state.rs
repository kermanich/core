//! The state repository and pins, with the real git program.
use ed25519_dalek::SigningKey;
use kermanich_control::exchange::{Pins, Raise, Raised};
use kermanich_gitsync::state::{Config, GitExchange, GitPins, own_key, read_config};
use kermanich_proto::exchange::{Exchange, Files, Written};
use kermanich_sign::Public;
use std::{
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
};

struct World {
    root: PathBuf,
}
impl Drop for World {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}
const NAMES: [&str; 3] = ["dev", "eu", "us"];
fn key(name: &str) -> SigningKey {
    SigningKey::from_bytes(&[name.as_bytes()[0]; 32])
}
impl World {
    fn new(name: &str) -> World {
        let root = std::env::temp_dir().join(format!("kerm-state-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("work")).unwrap();
        let w = World { root };
        w.git(".", &["init", "-q", "--bare", "state.git"]);
        w.git(".", &["init", "-q", "--bare", "-b", "main", "shop.git"]);
        w.git("work", &["init", "-q", "-b", "main"]);
        w.git("work", &["remote", "add", "origin", "../shop.git"]);
        w
    }
    fn git(&self, at: &str, args: &[&str]) -> String {
        let o = Command::new("git")
            .current_dir(self.root.join(at))
            .args(["-c", "user.name=ann", "-c", "user.email=ann@example.com", "-c", "commit.gpgsign=false"])
            .args(args)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .unwrap();
        assert!(o.status.success(), "{args:?}: {}", String::from_utf8_lossy(&o.stderr));
        String::from_utf8_lossy(&o.stdout).trim().to_owned()
    }
    fn address(&self, name: &str) -> String {
        format!("file://{}/{name}.git", self.root.display())
    }
    fn config(&self) -> Config {
        let mut t = format!("repository: {}\ninstallations:\n", self.address("state"));
        for n in NAMES {
            t += &format!("  {n}: {}\n", Public::from_key(&key(n)).line());
        }
        t += &format!("commits:\n  - repository: {}\n", self.address("shop"));
        read_config("state.yaml", t.as_bytes()).unwrap()
    }
    fn exchange(&self, me: &str, with: &SigningKey) -> GitExchange {
        let c = self.config();
        let dir = self.root.join(format!("mirrors-{me}"));
        GitExchange::new(&dir, c.state.as_ref().unwrap(), me, with.clone(), c.installations)
    }
    fn pins(&self, me: &str) -> GitPins {
        GitPins::new(&self.root.join(format!("pins-{me}")), &self.config().commits, me, key(me), None)
    }
    /// One commit of a person.
    fn commit(&self, files: &[(&str, &str)]) -> String {
        for (f, t) in files {
            let p = self.root.join("work").join(f);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, t).unwrap();
        }
        self.git("work", &["add", "-A"]);
        self.git("work", &["commit", "-qm", "work"]);
        self.git("work", &["push", "-q", "origin", "main"]);
        self.git("work", &["rev-parse", "HEAD"])
    }
}
fn files(l: &[(&str, &str)]) -> Files {
    l.iter().map(|(k, v)| ((*k).to_owned(), v.as_bytes().to_vec())).collect()
}
fn yes(w: Written) -> String {
    match w {
        Written::Yes { at } => at,
        w => panic!("{w:?}"),
    }
}

#[tokio::test]
async fn notes_are_signed_and_nothing_is_overwritten() {
    let w = World::new("notes");
    let (dev, eu) = (w.exchange("dev", &key("dev")), w.exchange("eu", &key("eu")));
    assert!(dev.changes("").await.unwrap().is_empty());
    assert!(dev.read("run/r1").await.unwrap().is_none());
    let one = files(&[("run.yaml", "a: 1\n"), ("results/r1/1.yaml", "ü\n")]);
    let first = yes(dev.write_if_unchanged("run/r1", None, &one, "run r1").await);
    // Git itself agrees that this is a whole commit.
    w.git("state.git", &["fsck", "--strict"]);

    assert_eq!(eu.changes("run/").await.unwrap()["run/r1"], first);
    let b = eu.read("run/r1").await.unwrap().unwrap();
    assert_eq!((b.by.as_deref(), &b.files, &b.at), (Some("dev"), &one, &first));
    assert!(b.time > 1_700_000_000_000);

    // Both know the first state, and one of them is faster.
    let second =
        yes(eu.write_if_unchanged("run/r1", Some(&first), &files(&[("run.yaml", "a: 2\n")]), "x").await);
    let late = dev.write_if_unchanged("run/r1", Some(&first), &files(&[("run.yaml", "a: 3\n")]), "x").await;
    assert_eq!(late, Written::Refused);
    assert_eq!(dev.write_if_unchanged("run/r1", None, &one, "x").await, Written::Refused);
    let b = {
        dev.changes("").await.unwrap();
        dev.read("run/r1").await.unwrap().unwrap()
    };
    assert_eq!((b.by.as_deref(), b.at, b.files.len()), (Some("eu"), second, 1));

    // Names that mean something else to git, or to us.
    for bad in ["main", "run/../x", "run/-x y", "installation/a.lock", "--mirror"] {
        assert_eq!(dev.write_if_unchanged(bad, None, &one, "x").await, Written::Refused, "{bad}");
    }
}
#[tokio::test]
async fn who_has_no_key_says_nothing() {
    let w = World::new("forged");
    let stranger = w.exchange("dev", &SigningKey::from_bytes(&[9; 32]));
    let f = files(&[("status.yaml", "installation: dev\n")]);
    yes(stranger.write_if_unchanged("installation/dev", None, &f, "x").await);
    let eu = w.exchange("eu", &key("eu"));
    eu.changes("").await.unwrap();
    let b = eu.read("installation/dev").await.unwrap().unwrap();
    assert_eq!((b.by, b.files.len()), (None, 0), "nobody reads what a stranger wrote");

    // A signature of dev under other words.
    let dev = w.exchange("dev", &key("dev"));
    let at = yes(dev.write_if_unchanged("run/a", None, &f, "real").await);
    let raw = w.git("state.git", &["cat-file", "commit", &at]);
    let file = w.root.join("raw");
    std::fs::write(&file, raw.replace("real", "fake") + "\n").unwrap();
    let fake = w.git("state.git", &["hash-object", "-t", "commit", "-w", file.to_str().unwrap()]);
    w.git("state.git", &["update-ref", "refs/heads/run/b", &fake]);
    // And one without any.
    let tree = w.git("state.git", &["rev-parse", &format!("{at}^{{tree}}")]);
    let plain = w.git("state.git", &["commit-tree", &tree, "-m", "x"]);
    w.git("state.git", &["update-ref", "refs/heads/run/c", &plain]);
    eu.changes("").await.unwrap();
    let mut by = vec![];
    for b in ["run/a", "run/b", "run/c"] {
        by.push(eu.read(b).await.unwrap().unwrap().by);
    }
    assert_eq!(by, [Some("dev".to_owned()), None, None]);
}
#[tokio::test(flavor = "multi_thread")]
async fn writers_at_the_same_time_lose_nothing() {
    let w = World::new("race");
    let mut all = tokio::task::JoinSet::new();
    for n in NAMES {
        let e = Arc::new(w.exchange(n, &key(n)));
        all.spawn(async move {
            let (mut done, mut refused) = (0, 0);
            while done < 8 {
                e.changes("").await.unwrap();
                let old = e.read("run/n").await.unwrap();
                let n = old
                    .as_ref()
                    .map_or(0, |b| String::from_utf8_lossy(&b.files["n"]).parse::<u32>().unwrap());
                let f = files(&[("n", &(n + 1).to_string())]);
                match e.write_if_unchanged("run/n", old.as_ref().map(|b| b.at.as_str()), &f, "n").await {
                    Written::Yes { .. } => done += 1,
                    Written::Refused => refused += 1,
                    Written::Unclear(t) => panic!("{t}"),
                }
            }
            refused
        });
    }
    let refused: u32 = all.join_all().await.iter().sum();
    assert_eq!(w.git("state.git", &["show", "run/n:n"]), "24");
    assert!(refused > 0, "they never met, so this shows nothing");
}
#[tokio::test]
async fn a_server_that_is_gone_is_not_an_empty_one() {
    let w = World::new("gone");
    let dev = w.exchange("dev", &key("dev"));
    let f = files(&[("a", "1")]);
    let at = yes(dev.write_if_unchanged("run/a", None, &f, "x").await);
    std::fs::rename(w.root.join("state.git"), w.root.join("away")).unwrap();
    assert!(dev.changes("").await.is_err());
    assert!(matches!(dev.write_if_unchanged("run/a", Some(&at), &f, "y").await, Written::Unclear(_)));
    std::fs::rename(w.root.join("away"), w.root.join("state.git")).unwrap();
    assert_eq!(dev.changes("").await.unwrap()["run/a"], at);
}

const TARGET: &str =
    "target: ID\ninstallation: WHO # home\nnamespace: /shop\npackages:\n  - {from: packages/shop} # ours\n";
fn target(who: &str) -> String {
    TARGET.replace("WHO", who)
}
#[tokio::test]
async fn pins_go_up_and_never_down() {
    let w = World::new("pins");
    let (dev, eu) = (target("dev"), target("eu"));
    let one = w.commit(&[
        ("packages/shop/a.yaml", "a: 1\n"),
        ("targets/dev/target.yaml", &dev),
        ("targets/eu/target.yaml", &eu),
    ]);
    let repository = w.address("shop");
    let folders = ["targets/dev".to_owned(), "targets/eu".to_owned()];
    let p = w.pins("dev");
    let raise = |commit, folders, pull_request| Raise {
        repository: &repository,
        package: "packages/shop",
        folders,
        commit,
        pull_request,
        run: "r1",
    };
    assert_eq!(p.newest(&repository, "packages/shop").await.unwrap(), one);
    assert_eq!(p.raise(raise(&one, &folders[..1], false)).await.unwrap(), Raised::Yes);
    let pins = p.read(&repository, "packages/shop", &folders, None).await.unwrap();
    assert_eq!(pins["targets/dev"].commit.as_ref(), Some(&one));
    assert_eq!((pins["targets/eu"].installation.as_str(), &pins["targets/eu"].commit), ("eu", &None));
    // Only the pin has changed, and the rest of the file not.
    let text = w.git("shop.git", &["show", "main:targets/dev/target.yaml"]);
    let want = dev.replace("{from: packages/shop}", &format!("{{from: packages/shop, commit: \"{one}\"}}"));
    assert_eq!(text.replace('"', ""), want.trim().replace('"', ""));
    // A commit that only touches a pin is no new version.
    assert_eq!(p.newest(&repository, "packages/shop").await.unwrap(), one);
    // Again: nothing is committed.
    let head = w.git("shop.git", &["rev-parse", "main"]);
    assert_eq!(p.raise(raise(&one, &folders[..1], false)).await.unwrap(), Raised::Yes);
    assert_eq!(w.git("shop.git", &["rev-parse", "main"]), head);

    w.git("work", &["pull", "-q", "origin", "main"]);
    let two = w.commit(&[("packages/shop/a.yaml", "a: 2\n")]);
    assert_eq!(p.newest(&repository, "packages/shop").await.unwrap(), two);
    assert_eq!(p.raise(raise(&two, &folders, false)).await.unwrap(), Raised::Yes);
    assert!(
        matches!(p.raise(raise(&one, &folders, false)).await.unwrap(), Raised::Never(_)),
        "back to an old one"
    );
    let strange = "0".repeat(40);
    assert!(matches!(p.raise(raise(&strange, &folders, false)).await.unwrap(), Raised::Never(_)));
    // At an old commit: what was there then.
    let then = p.read(&repository, "packages/shop", &folders, Some(&one)).await.unwrap();
    assert_eq!(then["targets/dev"].commit, None);
    let missing = ["targets/x".to_owned()];
    assert!(p.read(&repository, "packages/shop", &missing, None).await.is_err());
    assert!(p.read("file:///other", "packages/shop", &folders, None).await.is_err());

    // With a pull request the branch stays, and somebody merges.
    w.git("work", &["pull", "-q", "origin", "main"]);
    let three = w.commit(&[("packages/shop/a.yaml", "a: 3\n")]);
    for _ in 0..2 {
        let r = p.raise(raise(&three, &folders[1..], true)).await.unwrap();
        assert_eq!(r, Raised::Waits("the branch kermanich/r1-dev".into()));
    }
    assert_eq!(w.git("shop.git", &["rev-parse", "main"]), three);
    w.git("shop.git", &["update-ref", "refs/heads/main", "kermanich/r1-dev"]);
    assert_eq!(p.raise(raise(&three, &folders[1..], true)).await.unwrap(), Raised::Yes);
}
#[tokio::test(flavor = "multi_thread")]
async fn pins_at_the_same_time() {
    let w = World::new("pinrace");
    let texts: Vec<(String, String)> =
        NAMES.iter().map(|n| (format!("targets/{n}/target.yaml"), target(n))).collect();
    let mut all: Vec<(&str, &str)> = texts.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
    all.push(("packages/shop/a.yaml", "a: 1\n"));
    let one = w.commit(&all);
    let repository = w.address("shop");
    let mut tasks = tokio::task::JoinSet::new();
    for n in NAMES {
        let (p, repository, one) = (w.pins(n), repository.clone(), one.clone());
        tasks.spawn(async move {
            let folders = [format!("targets/{n}")];
            let r = Raise {
                repository: &repository,
                package: "packages/shop",
                folders: &folders,
                commit: &one,
                pull_request: false,
                run: "r",
            };
            p.raise(r).await.unwrap()
        });
    }
    assert_eq!(tasks.join_all().await, [Raised::Yes, Raised::Yes, Raised::Yes]);
    let folders = NAMES.map(|n| format!("targets/{n}"));
    let pins = w.pins("dev").read(&repository, "packages/shop", &folders, None).await.unwrap();
    assert!(pins.values().all(|p| p.commit.as_ref() == Some(&one)), "{pins:?}");
    assert_eq!(w.git("shop.git", &["rev-list", "--count", "main"]), "4");
}
/// Small in Git, large in memory.
#[tokio::test]
async fn nobody_makes_others_read_without_end() {
    let w = World::new("large");
    let many: Files = (0..1_001).map(|i| (format!("results/r/{i}.yaml"), b"x: 1\n".to_vec())).collect();
    let (dev, eu) = (w.exchange("dev", &key("dev")), w.exchange("eu", &key("eu")));
    let at = yes(dev.write_if_unchanged("installation/dev", None, &many, "x").await);
    eu.changes("").await.unwrap();
    let b = eu.read("installation/dev").await.unwrap().unwrap();
    assert_eq!((b.by, b.files.len(), &b.at), (None, 0, &at));
    // Its own branch is still read, or it would write over what it knew.
    assert_eq!(dev.read("installation/dev").await.unwrap().unwrap().files.len(), 1_001);
}
/// Another installation asks for a commit, and the own settings want a pull request.
#[tokio::test]
async fn the_own_settings_decide_about_review() {
    let w = World::new("policy");
    let one = w.commit(&[("packages/shop/a.yaml", "a: 1\n"), ("targets/dev/target.yaml", &target("dev"))]);
    let (repository, folders) = (w.address("shop"), ["targets/dev".to_owned()]);
    let ask = || Raise {
        repository: &repository,
        package: "packages/shop",
        folders: &folders,
        commit: &one,
        pull_request: false,
        run: "r",
    };
    let _ = w.pins("dev").reviewed(vec![repository.clone()]).raise(ask()).await;
    assert_eq!(w.git("shop.git", &["rev-parse", "main"]), one, "nothing was committed");
    assert_eq!(w.pins("dev").raise(ask()).await.unwrap(), Raised::Yes);
    assert_ne!(w.git("shop.git", &["rev-parse", "main"]), one);

    let t = format!("commits: [{{repository: '{repository}', pullRequest: true}}]");
    assert_eq!(read_config("f", t.as_bytes()).unwrap().reviewed, [repository.as_str()]);
    let t = t.replace("true", "sometimes");
    assert!(read_config("f", t.as_bytes()).unwrap_err().contains("true or false"));
}
#[tokio::test]
async fn a_refused_pin_says_so() {
    let w = World::new("hook");
    let one = w.commit(&[("packages/shop/a.yaml", "a: 1\n"), ("targets/dev/target.yaml", &target("dev"))]);
    let hook = w.root.join("shop.git/hooks/update");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    std::fs::write(&hook, "#!/bin/sh\necho no\nexit 1\n").unwrap();
    Command::new("chmod").arg("+x").arg(&hook).status().unwrap();
    let (repository, folders) = (w.address("shop"), ["targets/dev".to_owned()]);
    let r = Raise {
        repository: &repository,
        package: "packages/shop",
        folders: &folders,
        commit: &one,
        pull_request: false,
        run: "r",
    };
    assert!(matches!(w.pins("dev").raise(r).await.unwrap(), Raised::Never(_)));
}
#[test]
fn the_own_key() {
    let w = World::new("key");
    let file = w.root.join("state.key");
    let k = own_key(&file).unwrap();
    assert_eq!(own_key(&file).unwrap().to_bytes(), k.to_bytes());
    let line = std::fs::read_to_string(w.root.join("state.key.pub")).unwrap();
    assert!(Public::parse(&line).unwrap() == Public::from_key(&k));
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
    std::fs::write(&file, "short").unwrap();
    assert!(own_key(&file).is_err(), "a damaged key is never replaced");
    let bad = |t: &str| read_config("f", t.as_bytes()).unwrap_err();
    assert!(bad("repositories: x").contains("not known"));
    assert!(bad("repository: ext::sh").contains("not an address"));
    assert!(bad("{repository: 'https://x/y', key: '/a b'}").contains("full path"));
    let same = format!("installations: {{a: {0}, b: {0}}}", line.trim());
    assert!(bad(&same).contains("another installation"));
    let _ = Path::new("");
}
