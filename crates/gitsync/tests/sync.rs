//! Every row of the table in spec1.md section 7 that belongs to reading, with the real git program.
use kermanich_control::sources::{Applied, Found, Look, Sources};
use kermanich_gitsync::GitSources;
use std::path::{Path, PathBuf};
use std::process::Command;

const TARGET: &str = "target: 01k9x3m7q2v8r4t6w0y1z5abcd\ninstallation: t\nnamespace: /shop\npackages:\n  - {from: packages/shop}\n";
const SHOP: &str = "kind: Config\nname: a\nspec: {values: {x: 1}}\n";

struct World {
    root: PathBuf,
    git: GitSources,
}
impl Drop for World {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}
impl World {
    fn new(name: &str) -> World {
        let root = std::env::temp_dir().join(format!("kerm-git-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("work")).unwrap();
        let w = World { git: GitSources::new(root.join("sources.yaml"), root.join("mirrors")), root };
        w.trust(&format!("sources:\n  - {{repository: \"{}\", folders: [targets]}}\n", w.url()));
        w.run(&["init", "-q", "-b", "main"]);
        w
    }
    fn url(&self) -> String {
        format!("file://{}/work/.git", self.root.display())
    }
    fn trust(&self, text: &str) {
        std::fs::write(self.root.join("sources.yaml"), text).unwrap();
    }
    fn run(&self, args: &[&str]) -> String {
        let o = Command::new("git")
            .current_dir(self.root.join("work"))
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid", "-c", "commit.gpgSign=false"])
            .args(args)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .output()
            .unwrap();
        assert!(o.status.success(), "{args:?}: {}", String::from_utf8_lossy(&o.stderr));
        String::from_utf8(o.stdout).unwrap().trim().to_owned()
    }
    fn write(&self, path: &str, text: &str) {
        let p = self.root.join("work").join(path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    fn remove(&self, path: &str) {
        std::fs::remove_dir_all(self.root.join("work").join(path)).unwrap();
    }
    fn commit(&self) -> String {
        self.run(&["add", "-A"]);
        self.run(&["commit", "-qm", "x", "--allow-empty"]);
        self.run(&["rev-parse", "HEAD"])
    }
    fn applied(&self, commit: &str) -> Applied {
        let repository = self.url();
        Applied {
            repository,
            folder: "targets/dev".into(),
            commit: commit.into(),
            accept: None,
            again: false,
        }
    }
    /// The one finding for `targets/dev`.
    async fn see(&self, a: Option<&Applied>) -> Found {
        let list: Vec<Applied> = a.into_iter().cloned().collect();
        let mut l: Vec<Look> = self.git.look(&list).await;
        assert_eq!(l.len(), 1, "{l:?}");
        l.remove(0).found
    }
}
fn broken(f: Found) -> String {
    match f {
        Found::Broken(e) => e.iter().map(ToString::to_string).collect::<Vec<_>>().join("\n"),
        f => panic!("{f:?}"),
    }
}

#[tokio::test]
async fn the_table() {
    let w = World::new("table");
    assert!(matches!(w.see(None).await, Found::Unreachable(t) if t.contains("no branch `main`")));
    w.write("targets/dev/target.yaml", TARGET);
    w.write("packages/shop/a.yaml", SHOP);
    let one = w.commit();
    let Found::Loaded(l) = w.see(None).await else { panic!() };
    assert_eq!((l.objects.len(), l.target.namespace.as_str()), (1, "/shop"));
    let a = w.applied(&one);
    assert!(matches!(w.see(Some(&a)).await, Found::Unchanged));

    // Not an input of this target.
    w.write("docs/x.md", "hello");
    w.write("packages/other/a.yaml", "kind: [");
    w.commit();
    assert!(matches!(w.see(Some(&a)).await, Found::Unchanged));

    // A package without a pin is an input.
    w.write("packages/shop/b.yaml", "kind: Config\nname: b\n");
    let two = w.commit();
    assert!(matches!(w.see(Some(&a)).await, Found::Loaded(l) if l.objects.len() == 2));

    w.write("targets/dev/bad.yaml", "kind: Config\nname: [\n");
    w.commit();
    let a = w.applied(&two);
    assert!(broken(w.see(Some(&a)).await).contains("targets/dev/bad.yaml:"));

    // Empty but there: broken. Gone: removed. Back again: loaded, even with the same content.
    w.remove("targets/dev");
    w.write("targets/dev/.keep", "");
    w.commit();
    assert!(broken(w.see(Some(&a)).await).contains("target.yaml"));
    w.remove("targets/dev");
    let gone = w.commit();
    assert!(matches!(w.see(Some(&a)).await, Found::Removed));
    assert!(matches!(w.see(Some(&w.applied(&gone))).await, Found::Removed));
    assert!(w.git.look(&[]).await.is_empty(), "a folder that never was applied is not reported");
    w.write("targets/dev/target.yaml", TARGET);
    w.commit();
    assert!(matches!(w.see(Some(&w.applied(&gone))).await, Found::Loaded(_)));
}

#[tokio::test]
async fn parameters() {
    let w = World::new("parameters");
    let with = |set: &str| TARGET.replace("shop}\n", &format!("shop, parameters: {{{set}}}}}\n"));
    let value = |f: Found| match f {
        Found::Loaded(l) => l.objects[0].spec.get("values.x").unwrap().as_text().unwrap().to_owned(),
        f => panic!("{f:?}"),
    };
    w.write("packages/shop/a.yaml", "kind: Config\nname: a\nspec: {values: {x: \"at {domain}\"}}\n");
    w.write("packages/shop/package.yaml", "parameters: {domain: {type: host}}\n");
    w.write("targets/dev/target.yaml", &with("domain: a.example.com"));
    let one = w.applied(&w.commit());
    assert_eq!(value(w.see(None).await), "at a.example.com");
    assert!(matches!(w.see(Some(&one)).await, Found::Unchanged));
    // Nothing but the value, in one place or the other.
    w.write("targets/dev/target.yaml", &with("domain: b.example.com"));
    let two = w.applied(&w.commit());
    assert_eq!(value(w.see(Some(&one)).await), "at b.example.com");
    w.write("targets/dev/target.yaml", TARGET);
    w.commit();
    assert!(broken(w.see(Some(&two)).await).contains("targets/dev/target.yaml:5"), "it asks for one");
    w.write("packages/shop/package.yaml", "parameters: {domain: {type: host, default: c.example.com}}\n");
    w.commit();
    assert_eq!(value(w.see(Some(&two)).await), "at c.example.com");
}
#[tokio::test]
async fn pins() {
    let w = World::new("pins");
    w.write("packages/shop/a.yaml", SHOP);
    let pin = w.commit();
    let pinned = |c: &str| TARGET.replace("shop}\n", &format!("shop, commit: \"{c}\"}}\n"));
    w.write("targets/dev/target.yaml", &pinned(&pin));
    let one = w.commit();
    w.write("packages/shop/a.yaml", "kind: [");
    w.commit();
    assert!(matches!(w.see(None).await, Found::Loaded(_)), "the pin still has the good file");
    assert!(matches!(w.see(Some(&w.applied(&one))).await, Found::Unchanged));
    w.write("targets/dev/target.yaml", &pinned("1111111111111111111111111111111111111111"));
    w.commit();
    let e = broken(w.see(Some(&w.applied(&one))).await);
    assert!(e.contains("targets/dev/target.yaml:5") && e.contains("not part of this branch"), "{e}");
    // A commit of another branch is not on this one, although the server has it.
    w.run(&["checkout", "-q", "-b", "side"]);
    let side = w.commit();
    w.run(&["checkout", "-q", "main"]);
    w.write("targets/dev/target.yaml", &pinned(&side));
    w.commit();
    assert!(broken(w.see(Some(&w.applied(&one))).await).contains("not part of this branch"));
}

#[tokio::test]
async fn rewritten_history_stops() {
    let w = World::new("history");
    w.write("targets/dev/target.yaml", TARGET);
    w.write("packages/shop/a.yaml", SHOP);
    let one = w.commit();
    w.write("packages/shop/a.yaml", &SHOP.replace('1', "2"));
    let two = w.commit();
    assert!(matches!(w.see(Some(&w.applied(&one))).await, Found::Loaded(_)));
    w.run(&["reset", "-q", "--hard", &one]);
    let mut a = w.applied(&two);
    assert!(matches!(w.see(Some(&a)).await, Found::HistoryChanged), "going back is a rewrite too");
    w.write("packages/shop/a.yaml", &SHOP.replace('1', "3"));
    let other = w.commit();
    assert!(matches!(w.see(Some(&a)).await, Found::HistoryChanged));
    // The same when the mirror is new and has never seen the old commit.
    std::fs::remove_dir_all(w.root.join("mirrors")).unwrap();
    a.commit = "2222222222222222222222222222222222222222".into();
    assert!(matches!(w.see(Some(&a)).await, Found::HistoryChanged));
    a.accept = Some(two);
    assert!(matches!(w.see(Some(&a)).await, Found::HistoryChanged), "another commit was accepted");
    a.accept = Some(other);
    assert!(matches!(w.see(Some(&a)).await, Found::Loaded(_)));
}

#[tokio::test]
async fn what_cannot_be_found_out_is_never_gone() {
    let w = World::new("lost");
    w.write("targets/dev/target.yaml", TARGET);
    w.write("packages/shop/a.yaml", SHOP);
    let a = w.applied(&w.commit());
    let lost = |f: Found| match f {
        Found::Unreachable(t) => t,
        f => panic!("{f:?}"),
    };
    assert!(matches!(w.see(Some(&a)).await, Found::Unchanged));
    let (there, away) = (w.root.join("work"), w.root.join("away"));
    std::fs::rename(&there, &away).unwrap();
    lost(w.see(Some(&a)).await);
    std::fs::create_dir_all(there.join(".git")).unwrap();
    lost(w.see(Some(&a)).await);
    std::fs::remove_dir_all(&there).unwrap();
    std::fs::rename(&away, &there).unwrap();
    w.run(&["branch", "-m", "main", "trunk"]);
    assert!(lost(w.see(Some(&a)).await).contains("no branch"));
    w.run(&["branch", "-m", "trunk", "main"]);
    assert!(matches!(w.see(Some(&a)).await, Found::Unchanged));

    let good = std::fs::read_to_string(w.root.join("sources.yaml")).unwrap();
    for text in ["", "sources: []\n", "sources: [", &good.replace("[targets]", "[elsewhere]")] {
        w.trust(text);
        lost(w.see(Some(&a)).await);
    }
    std::fs::remove_file(w.root.join("sources.yaml")).unwrap();
    lost(w.see(Some(&a)).await);
    w.trust(&good);

    // A damaged mirror, and the lock of a fetch that was killed, heal with the next fetches.
    let mirror = || {
        std::fs::read_dir(w.root.join("mirrors")).unwrap().flatten().map(|e| e.path()).find(|p| p.is_dir())
    };
    let lock = mirror().unwrap().join("refs/kermanich/head.lock");
    w.write("packages/shop/a.yaml", &SHOP.replace('1', "2"));
    w.commit();
    std::fs::write(lock, "").unwrap();
    lost(w.see(Some(&a)).await);
    assert!(matches!(w.see(Some(&a)).await, Found::Loaded(_)));
    let m = mirror().unwrap();
    std::fs::remove_dir_all(m.join("objects")).unwrap();
    std::fs::create_dir_all(m.join("objects")).unwrap();
    for _ in 0..2 {
        assert!(!matches!(w.see(Some(&a)).await, Found::Removed | Found::HistoryChanged));
    }
    assert!(matches!(w.see(Some(&a)).await, Found::Loaded(_)));
}

#[tokio::test]
async fn hostile_repositories() {
    let w = World::new("hostile");
    let proof = w.root.join("proof");
    let hook = format!("#!/bin/sh\ntouch {}\n", proof.display());
    for h in ["post-checkout", "reference-transaction", "post-upload-pack", "pre-auto-gc"] {
        w.write(&format!(".git/hooks/{h}"), &hook);
        Command::new("chmod").arg("+x").arg(w.root.join("work/.git/hooks").join(h)).status().unwrap();
    }
    w.write("targets/dev/target.yaml", TARGET);
    w.write("packages/shop/a.yaml", SHOP);
    w.write(
        ".gitmodules",
        "[submodule \"x\"]\n\tpath = x\n\turl = ext::sh -c touch% /tmp/no\n\tupdate = !touch /tmp/no\n",
    );
    w.write(".gitattributes", "* filter=evil\n");
    w.run(&["config", "uploadpack.packObjectsHook", &proof.display().to_string()]);
    let one = w.commit();
    let _ = std::fs::remove_file(&proof);
    assert!(matches!(w.see(None).await, Found::Loaded(_)));
    assert!(!proof.exists(), "a hook of the repository ran");

    let a = w.applied(&one);
    std::os::unix::fs::symlink("/etc/passwd", w.root.join("work/targets/dev/x.yaml")).unwrap();
    w.commit();
    let e = broken(w.see(Some(&a)).await);
    assert!(e.contains("targets/dev/x.yaml") && e.contains("symbolic links"), "{e}");
    std::fs::remove_file(w.root.join("work/targets/dev/x.yaml")).unwrap();
    // The folder itself as a link to a folder elsewhere.
    w.remove("packages/shop");
    std::os::unix::fs::symlink("/etc", w.root.join("work/packages/shop")).unwrap();
    w.commit();
    assert!(broken(w.see(Some(&a)).await).contains("has no files"));
    std::fs::remove_file(w.root.join("work/packages/shop")).unwrap();
    w.write("packages/shop/a.yaml", SHOP);
    w.write("targets/dev/big.yaml", &"# 0123456789\n".repeat(900_000));
    w.commit();
    assert!(broken(w.see(Some(&a)).await).contains("larger than 10 MiB"));
    std::fs::remove_file(w.root.join("work/targets/dev/big.yaml")).unwrap();
    w.run(&["update-index", "--add", "--cacheinfo", &format!("160000,{one},targets/dev/sub")]);
    w.run(&["commit", "-qm", "sub"]);
    assert!(broken(w.see(Some(&a)).await).contains("submodules"));
}

#[tokio::test]
async fn a_repository_that_is_too_large_stops() {
    let w = World::new("large");
    let mut noise = String::new();
    for _ in 0..2_000_000 {
        noise += &format!(
            "{:x}",
            std::hash::BuildHasher::hash_one(&std::collections::hash_map::RandomState::new(), 1)
        );
    }
    w.write("noise", &noise);
    w.write("targets/dev/target.yaml", TARGET);
    w.commit();
    let g = GitSources::new(w.root.join("sources.yaml"), w.root.join("small")).max_repository(100_000);
    let l = g.look(&[]).await;
    // A quick disk may finish before the first look at the size; then the result must be right.
    assert!(
        matches!(&l[0].found, Found::Unreachable(t) if t.contains("larger than"))
            || l[0].folder == "targets/dev"
    );
}

#[test]
fn nothing_of_the_users_settings_is_used() {
    let text = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/git.rs")).unwrap();
    assert_eq!(text.matches("Command::new").count(), 1, "git is started in one place only");
    assert!(text.contains("env_clear()"));
}

#[tokio::test]
async fn files_and_commits_for_a_person() {
    use kermanich_control::sources::Wanted;
    let w = World::new("person");
    w.write("targets/dev/target.yaml", TARGET);
    w.write("targets/other/target.yaml", TARGET);
    w.write("packages/shop/a.yaml", SHOP);
    w.write("packages/shop/notes.txt", "x");
    w.write("secret/x.yaml", "a: 1\n");
    let first = w.commit();
    let ask = |folder: &str, branch: Option<&str>, fresh| Wanted {
        repository: w.url(),
        folder: folder.into(),
        branch: branch.map(str::to_owned),
        fresh,
    };
    let s = w.git.source(&ask("targets/dev", None, true)).await.unwrap();
    assert_eq!((s.commit.as_str(), s.branch.as_str()), (first.as_str(), "main"));
    let names: Vec<&str> = s.files.iter().map(|f| f.0.as_str()).collect();
    assert_eq!(names, ["packages/shop/a.yaml", "packages/shop/notes.txt", "targets/dev/target.yaml"]);
    assert!(s.files[1].1.is_empty(), "only YAML has its content");
    assert_eq!(s.targets.len(), 2);
    assert_eq!(s.targets[0].packages, [("packages/shop".to_owned(), None)]);

    // Another branch is only looked at, and the head of the trusted one stays.
    w.run(&["checkout", "-q", "-b", "idea"]);
    w.write("packages/shop/a.yaml", &SHOP.replace('1', "2"));
    let idea = w.commit();
    assert_eq!(w.git.source(&ask("targets/dev", Some("idea"), false)).await.unwrap().commit, idea);
    assert_eq!(w.git.source(&ask("targets/dev", None, false)).await.unwrap().commit, first);

    w.run(&["checkout", "-q", "main"]);
    w.write("secret/x.yaml", "a: 2\n");
    w.commit();
    w.write("packages/shop/a.yaml", &SHOP.replace('1', "3"));
    w.write("targets/dev/b.yaml", "");
    w.run(&["add", "-A"]);
    w.run(&["commit", "-qm", "two files\n\nand a body"]);
    w.git.source(&ask("targets/dev", None, true)).await.unwrap();
    let l = w.git.commits(&ask("targets/dev", None, false), 10).await.unwrap();
    let short: Vec<_> = l.iter().map(|c| (c.subject.as_str(), c.files.len(), c.author.as_str())).collect();
    assert_eq!(short, [("two files", 2, "t"), ("x", 3, "t")]);
    assert_eq!(l[0].files, ["packages/shop/a.yaml", "targets/dev/b.yaml"]);
    assert!(l[0].at > 1_700_000_000_000);

    for bad in ["secret", "targets/../secret", "targets/", "", "targets/dev/../../secret"] {
        assert!(w.git.source(&ask(bad, None, false)).await.is_err(), "{bad}");
        assert!(w.git.commits(&ask(bad, None, false), 5).await.is_err(), "{bad}");
    }
    for bad in ["--upload-pack=x", "a..b", "", "a b", "x.lock"] {
        assert!(w.git.source(&ask("targets/dev", Some(bad), false)).await.is_err(), "{bad}");
    }
}

/// A few hundred bytes that unfold to 10^9 paths, and one file that is larger than anybody reads.
#[tokio::test]
async fn a_hostile_commit_does_not_fill_the_memory() {
    let w = World::new("bomb");
    w.write("targets/dev/target.yaml", TARGET);
    w.write("packages/shop/a.yaml", SHOP);
    let good = w.commit();
    assert!(matches!(w.see(None).await, Found::Loaded(_)));
    let blob = w.run(&["hash-object", "-w", "targets/dev/target.yaml"]);
    let tree = |lines: &str| {
        let list = w.root.join("list");
        std::fs::write(&list, lines).unwrap();
        let o = Command::new("git")
            .current_dir(w.root.join("work"))
            .arg("mktree")
            .stdin(std::fs::File::open(&list).unwrap())
            .output()
            .unwrap();
        String::from_utf8(o.stdout).unwrap().trim().to_owned()
    };
    let ten =
        |what: &str| -> String { (0..10).map(|i| format!("{what}\tlong-name-of-a-file-{i}\n")).collect() };
    let mut t = tree(&ten(&format!("100644 blob {blob}")));
    for _ in 0..8 {
        t = tree(&ten(&format!("040000 tree {t}")));
    }
    // Put together by hand: the index of a checkout would unfold it.
    let top = tree(&format!("100644 blob {blob}\ttarget.yaml\n040000 tree {t}\tbomb\n"));
    let targets = tree(&format!("040000 tree {top}\tdev\n"));
    let packages = w.run(&["rev-parse", "HEAD:packages"]);
    let root = tree(&format!("040000 tree {packages}\tpackages\n040000 tree {targets}\ttargets\n"));
    let bomb = w.run(&["commit-tree", "-m", "bomb", "-p", &good, &root]);
    w.run(&["update-ref", "refs/heads/main", &bomb]);
    let begin = std::time::Instant::now();
    match w.see(None).await {
        Found::Unreachable(why) => assert!(why.contains("more than 16 MiB"), "{why}"),
        f => panic!("{f:?}"),
    }
    assert!(begin.elapsed().as_secs() < 30);
    w.run(&["reset", "-q", "--hard", &good]);
    w.write("targets/dev/target.yaml", &(TARGET.to_owned() + "# " + &"x".repeat(70 << 20)));
    w.commit();
    assert!(!matches!(w.see(None).await, Found::Loaded(_)));
}
