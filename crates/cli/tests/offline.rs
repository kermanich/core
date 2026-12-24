//! What works on a computer without an installation: the real program, in folders of its own.
use serde_json::Value as Json;
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

struct Place(PathBuf);
impl Drop for Place {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
impl Place {
    fn new(name: &str) -> Place {
        let p = std::env::temp_dir().join(format!("kerm-offline-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(p.join("home")).unwrap();
        fs::create_dir_all(p.join("repo")).unwrap();
        Place(p.canonicalize().unwrap())
    }
    fn repo(&self) -> PathBuf {
        self.0.join("repo")
    }
    fn put(&self, name: &str, text: &str) {
        let p = self.repo().join(name);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, text).unwrap();
    }
    fn with(&self, args: &str, more: &[(&str, &str)]) -> (i32, String, String) {
        let mut c = Command::new(env!("CARGO_BIN_EXE_kermanich"));
        c.args(args.split_whitespace()).current_dir(self.repo()).stdin(Stdio::null());
        for k in
            ["KERMANICH_RUN", "KERMANICH_REMOTE", "KERMANICH_TYPES", "KERMANICH_NAMESPACE", "GITHUB_ACTIONS"]
        {
            c.env_remove(k);
        }
        c.env("HOME", self.0.join("home")).envs(more.iter().copied());
        let o = c.output().unwrap();
        let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
        (o.status.code().unwrap(), text(&o.stdout), text(&o.stderr))
    }
    fn run(&self, args: &str) -> (i32, String, String) {
        self.with(args, &[])
    }
    fn git(&self, args: &str) {
        let mut c = Command::new("git");
        c.args(["-c", "user.name=a", "-c", "user.email=a@example.com", "-c", "commit.gpgsign=false"]);
        c.args(args.split_whitespace()).current_dir(self.repo());
        // Nothing of whoever runs this test.
        c.env("GIT_CONFIG_GLOBAL", "/dev/null").env("GIT_CONFIG_NOSYSTEM", "1");
        assert!(c.output().unwrap().status.success(), "git {args}");
    }
}
const TARGET: &str = "target: 01k9x3m7q2v8r4t6w0y1z5abcd\ninstallation: laptop\nnamespace: /shop\n";

/// The way of somebody who has just installed the program: a starter, a check, a mistake, an editor.
#[test]
fn from_nothing_to_checked_files() {
    let p = Place::new("way");
    // Built by hand, it knows no image, and says how to get one. Nothing without one is applied by mistake.
    let (code, out, err) = p.run("init none --starter service --name shop");
    assert!(code == 0 && out.contains("core/release/hello.sh"), "{out}{err}");
    let (code, out, _) = p.run("check none");
    assert!(code == 1 && out.contains("names no image yet"), "{out}");
    for (starter, more, file) in [
        ("service", "--host shop.example.com", "route.yaml"),
        ("database", "", "database.yaml"),
        ("aws", "--account 123456789012 --region eu-north-1", "files.yaml"),
    ] {
        let image = format!("--image registry.example.com/shop@sha256:{}", "a".repeat(64));
        let more = format!("{more} {image}");
        let (code, out, err) = p.run(&format!("init new-{starter} --starter {starter} --name shop {more}"));
        assert!(
            code == 0 && !out.contains("hello.sh") && out.contains(file) && out.contains("kermanich check"),
            "{starter}: {out}{err}"
        );
        let (code, out, err) = p.run(&format!("check new-{starter} --strict"));
        assert!(code == 0 && out.contains("No mistakes in"), "{starter}: {out}{err}");
        assert!(out.contains("Only an installation can say"), "{out}");
        // Nothing is written over.
        let (code, _, err) = p.run(&format!("init new-{starter} --starter {starter} --name shop {more}"));
        assert!(code == 1 && err.contains("exists already. Nothing was written"), "{err}");
    }
    let bad = p.repo().join("new-service/targets/dev/shop.yaml");
    fs::write(&bad, fs::read_to_string(&bad).unwrap().replace("copies", "copeis")).unwrap();
    let (code, out, _) = p.run("check new-service");
    assert!(
        code == 1
            && out
                .contains("shop.yaml:5: error: Service/shop: `copeis` is not known. Did you mean `copies`?"),
        "{out}"
    );
    for (args, want) in [
        ("init x", "--starter service, database or aws"),
        ("init x --starter aws", "--account"),
        ("init x --starter service --name A_b", "is no name for the service"),
        ("init x --starter aws --account 12 --region eu-north-1", "12 digits"),
    ] {
        let (code, _, err) = p.run(args);
        assert!(code == 1 && err.contains(want) && !p.repo().join("x").exists(), "{args}: {err}");
    }
}

#[test]
fn check_finds_what_somebody_means() {
    let p = Place::new("means");
    p.put("targets/a/target.yaml", &format!("{TARGET}packages: [{{from: packages/used}}]\n"));
    p.put("targets/a/x.yaml", "kind: Config\nname: x\nspec: {values: {a: 1}}\n");
    p.put("targets/a/y.yaml", "kind: Config\nname: y\nspec: {vales: {a: 1}}\n");
    p.put("packages/used/u.yaml", "kind: Config\nname: u\nspec: {emty: true}\n");
    p.put("packages/free/f.yaml", "kind: Config\nname: f\nspec: {fils: {}}\n");
    // Neither ours nor a reason to stop.
    p.put("charts/values.yaml", "a: [\n");
    std::os::unix::fs::symlink("/nowhere", p.repo().join("link")).unwrap();
    let all = p.run("check").1;
    for want in ["y.yaml:3", "packages/used/u.yaml:3", "packages/free/f.yaml:3", "3 mistakes"] {
        assert!(all.contains(want), "{want} not in {all}");
    }
    assert!(!all.contains("charts"), "{all}");
    // One file, as an editor or a hook asks for it.
    assert_eq!(p.run("check targets/a/x.yaml").0, 0);
    let one = p.run("check targets/a/y.yaml").1;
    assert!(one.contains("Did you mean `values`?") && one.contains("1 mistake "), "{one}");
    let (code, _, err) = p.run("check charts");
    assert!(code == 1 && err.contains("kermanich init"), "{err}");
    // A copied folder with the same ID.
    p.put("targets/b/target.yaml", TARGET);
    p.put("targets/b/x.yaml", "kind: Config\nname: x\nspec: {values: {a: 1}}\n");
    assert!(p.run("check targets").1.contains("is the ID of targets/a already"));
}

/// A mistake in them shows only after minutes on three machines.
#[test]
fn the_files_of_the_tests_on_machines_are_good() {
    let p = Place::new("machines");
    let from = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../e2e/testing/shop");
    for f in ["target.yaml", "hello.yaml", "counter.yaml"] {
        let text = std::fs::read_to_string(from.join(f)).unwrap();
        p.put(&format!("targets/a/{f}"), &text.replace("DIGEST", &format!("sha256:{}", "1".repeat(64))));
    }
    let (code, out, err) = p.run("check targets/a");
    assert_eq!(code, 0, "{out}{err}");
    let counter = std::fs::read_to_string(from.join("counter.yaml")).unwrap();
    p.put("targets/a/counter.yaml", &counter.replace("  access: [{to: Service/counter}]\n", ""));
    let (code, out, err) = p.run("check targets/a");
    assert!(code != 0 && (out.clone() + &err).contains("does not list Service/counter"), "{out}{err}");
}

#[test]
fn a_pinned_package_is_read_from_git() {
    let p = Place::new("pins");
    p.put("packages/shop/a.yaml", "kind: Config\nname: a\nspec: {vales: {a: 1}}\n");
    p.git("init -q");
    p.git("add .");
    p.git("commit -q -m a");
    let head = fs::read_dir(p.repo().join(".git/refs/heads")).unwrap().next().unwrap().unwrap().path();
    let commit = fs::read_to_string(head).unwrap();
    // Corrected since, and the target still has the old one.
    p.put("packages/shop/a.yaml", "kind: Config\nname: a\nspec: {values: {a: 1}}\n");
    let pin = |c: &str| format!("{TARGET}packages: [{{from: packages/shop, commit: \"{}\"}}]\n", c.trim());
    p.put("targets/a/target.yaml", &pin(&commit));
    let (code, out, _) = p.run("check targets/a");
    assert!(code == 1 && out.contains("packages/shop/a.yaml:3") && out.contains("`values`"), "{out}");
    p.put("targets/a/target.yaml", &pin(&"0".repeat(40)));
    let (code, out, _) = p.run("check targets/a --json");
    let j: Json = serde_json::from_str(&out).unwrap();
    assert!(code == 1 && j["result"] == "unreadable", "{out}");
    assert!(out.contains("fetch-depth: 0"), "{out}");
}

/// The forms that other programs read. Names of fields and words are fixed.
#[test]
fn reports_for_programs() {
    let p = Place::new("reports");
    p.put("targets/a b/target.yaml", TARGET);
    p.put(
        "targets/a b/x.yaml",
        "kind: Config\nname: x\nspec:\n  values:\n    A_TOKEN: \"5%,\\n::error::<x>\"\n---\nkind: Confg\nname: y\n",
    );
    let (code, out, _) = p.run("check --json");
    let j: Json = serde_json::from_str(&out).unwrap();
    assert!(code == 1 && j["format"] == 1 && j["result"] == "mistakes", "{out}");
    assert_eq!(j["targets"][0]["folder"], "targets/a b");
    let kind = &j["problems"][1];
    assert_eq!(
        (&kind["severity"], &kind["rule"], &kind["meant"]),
        (&"error".into(), &"kind".into(), &"Config".into())
    );
    assert_eq!((&kind["file"], &kind["line"]), (&"targets/a b/x.yaml".into(), &7.into()));
    assert_eq!(
        (&j["problems"][0]["severity"], &j["problems"][0]["rule"]),
        (&"warning".into(), &"secret".into())
    );

    let s: Json = serde_json::from_str(&p.run("check --format sarif").1).unwrap();
    assert_eq!(s["version"], "2.1.0");
    let r = &s["runs"][0]["results"][1];
    let at = &r["locations"][0]["physicalLocation"];
    assert_eq!(
        (&at["artifactLocation"]["uri"], &at["region"]["startLine"]),
        (&"targets/a%20b/x.yaml".into(), &7.into())
    );
    let rules = s["runs"][0]["tool"]["driver"]["rules"].as_array().unwrap();
    assert!(rules.iter().any(|x| x["id"] == r["ruleId"]));

    let g = p.with("check", &[("GITHUB_ACTIONS", "true")]).1;
    assert!(g.contains("::error file=targets/a b/x.yaml,line=7,title=kermanich%3A kind::Confg/y has"), "{g}");
    let x = p.run("check --format junit").1;
    assert!(x.contains("<testsuites name=\"kermanich check\" tests=\"1\" failures=\"1\">"), "{x}");

    // Only the warning is left: good, unless somebody is strict.
    p.put("targets/a b/x.yaml", "kind: Config\nname: x\nspec: {values: {A_TOKEN: abc}}\n");
    assert_eq!((p.run("check").0, p.run("check --strict").0), (0, 1));
    assert!(p.with("check --strict", &[("GITHUB_ACTIONS", "true")]).1.starts_with("::error "));
    let (code, out, _) = p.run("check --format sarif --output r.sarif");
    assert!(code == 0 && out.contains("1 warning") && p.repo().join("r.sarif").exists(), "{out}");
    assert_eq!(p.run("check --json --format junit").0, 1);
    // Never more annotations than somebody can look at.
    let many: Vec<String> = (0..60).map(|n| format!("kind: Config\nname: c{n}\nspec: {{x: 1}}\n")).collect();
    p.put("targets/a b/x.yaml", &many.join("---\n"));
    let g = p.run("check --format github").1;
    assert!(g.matches("::error").count() == 50 && g.contains("10 more are not shown"), "{g}");
}

#[test]
fn explain_needs_nobody() {
    let p = Place::new("explain");
    let (code, all, _) = p.run("explain");
    assert!(code == 0 && all.contains("Postgres ") && !all.to_lowercase().contains("sim/"), "{all}");
    let one = p.run("explain service").1;
    assert!(one.contains("Example:") && one.contains("kind: Service"), "{one}");
    assert!(p.run("explain Service.pod.containers.checks.ready").1.contains("http: "));
    let (code, _, err) = p.run("explain Service.rolout");
    assert!(code == 1 && err.contains("Did you mean `rollout`?"), "{err}");
    let j: Json = serde_json::from_str(&p.run("explain --json").1).unwrap();
    assert!(j.as_array().unwrap().iter().any(|k| k["kind"] == "Route"));
}

/// Types of a cloud lie in a file beside the program. Then all three commands know them.
#[test]
fn types_of_a_cloud_are_found() {
    let p = Place::new("types");
    p.put(
        "targets/a/target.yaml",
        &format!("{TARGET}aws: {{account: \"123456789012\", region: eu-north-1}}\n"),
    );
    p.put("targets/a/q.yaml", "kind: AWS::Test::Queue\nname: q\nspec: {Delya: 5}\n");
    let (code, out, _) = p.run("check");
    assert!(code == 0 && out.contains("AWS::Test::Queue/q: its type is not known on this computer"), "{out}");
    let v = serde_json::json!({"definition": "aws/AWS::Test::Queue", "version": "1", "about": "A queue.",
        "spec": {"Delay": {"type": "int", "about": "Seconds."}}});
    let d = kermanich_model::Definition::from_value(&kermanich_model::Value::from_json(&v), &|_| 0).unwrap();
    let bytes = kermanich_types::package::write(
        &kermanich_types::package::Head { publisher: "aws".into(), ..Default::default() },
        &[d],
    );
    let hash = kermanich_types::package::Package::open(bytes.clone()).unwrap().hash;
    let dir = p.0.join("home/.config/kermanich");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("aws.types"), bytes).unwrap();
    fs::write(dir.join("types.yaml"), format!("packages: [{{file: aws.types, hash: {hash}}}]\n")).unwrap();
    let (code, out, _) = p.run("check");
    assert!(code == 1 && out.contains("Did you mean `Delay`?"), "{out}");
    assert!(p.run("explain AWS::Test::Queue.Delay").1.contains("Seconds."));
    assert_eq!(p.run("schema").0, 0);
    assert!(
        fs::read_to_string(p.repo().join(".kermanich/schema/targets.json"))
            .unwrap()
            .contains("AWS::Test::Queue")
    );
}

#[test]
fn schemas_for_editors() {
    let p = Place::new("schema");
    assert_eq!(p.run("schema --check").0, 1);
    let (code, out, _) = p.run("schema");
    assert!(code == 0 && out.contains(".vscode/settings.json"), "{out}");
    assert_eq!(p.run("schema --check").0, 0);
    let read =
        |n: &str| -> Json { serde_json::from_str(&fs::read_to_string(p.repo().join(n)).unwrap()).unwrap() };
    let settings = read(".vscode/settings.json");
    for (file, _) in settings["yaml.schemas"].as_object().unwrap() {
        assert!(read(file)["title"].as_str().unwrap().contains("kermanich"), "{file}");
    }
    // Settings of somebody stay as they are.
    p.put(".vscode/settings.json", "{\n  // mine\n}\n");
    let out = p.run("schema").1;
    assert!(out.contains("Add this to .vscode/settings.json"), "{out}");
    assert!(fs::read_to_string(p.repo().join(".vscode/settings.json")).unwrap().contains("// mine"));
    let one: Json = serde_json::from_str(&p.run("schema --print service").1).unwrap();
    assert_eq!(one["title"], "Service");
    assert_eq!(p.run("schema --print Servic").0, 1);
}

/// Somebody without an installation is told what was looked for and what to do, not to restart a service.
#[test]
fn nobody_to_ask() {
    if Path::new("/run/kermanich").exists() {
        return;
    }
    let p = Place::new("nobody");
    for args in ["status", "get", "why Service/x"] {
        let (code, _, err) = p.run(args);
        assert_eq!(code, 1);
        for want in ["/run/kermanich", ".config/kermanich/cores", "key use", "kermanich check"] {
            assert!(err.contains(want), "{args}: {want} not in {err}");
        }
        assert!(!err.contains("systemctl"), "{err}");
    }
    p.put("targets/a/target.yaml", TARGET);
    for (args, want) in [
        ("plan .", "name one below ./targets"),
        ("plan targets", "kermanich init"),
        ("plan /nowhere", "/nowhere: No such file"),
    ] {
        let err = p.run(args).2;
        assert!(err.contains(want), "{args}: {want} not in {err}");
    }
}

/// `kermanich member alone` runs these two on a copy of the store, each as a program of its own.
#[test]
fn a_store_that_does_not_run_says_which_secrets_it_names() {
    use kermanich_control::{db::Db, histories::HistoryRow, world::World};
    use kermanich_store::{DiskStore, Options};
    let place = Place::new("secrets");
    let data = place.0.join("data");
    fs::create_dir_all(&data).unwrap();
    let id = |n: u8| format!("01k9x3m7q2v8r4t6w0y1z5ab{n:02}");
    let row: HistoryRow = serde_json::from_value(serde_json::json!({
        "volume": id(1), "number": 1, "name": "/shop/Volume/uploads", "keep": 1, "key_made": true,
        "key": {"namespace": id(2), "secret": id(3), "version": 1},
    }))
    .unwrap();
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let store = std::sync::Arc::new(DiskStore::open(&data, Options::default()).await.unwrap());
        store.raise_format(kermanich_proto::version::FORMAT).await.unwrap();
        let db = Db::new(store.clone(), World::real());
        let mut tx = db.tx("test");
        tx.put(row);
        db.commit(tx).await.unwrap();
        store.close().await;
    });
    let at = [("KERMANICH_DATA", data.to_str().unwrap())];
    for what in ["store recover --yes", "store secrets"] {
        let (code, out, err) = place.with(what, &at);
        assert_eq!((code, err.as_str()), (0, ""), "{what}: {out}");
        if what == "store secrets" {
            let all: Json = serde_json::from_str(&out).unwrap();
            let one = serde_json::json!({"namespace": id(2), "secret": id(3), "version": 1});
            assert_eq!(
                all,
                serde_json::json!([["the password of the backups of /shop/Volume/uploads", one]])
            );
        }
    }
}
