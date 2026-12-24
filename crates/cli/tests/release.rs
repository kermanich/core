//! `kermanich release`, `setup --from` and `upgrade --from` with a release that a key of the test has signed.
//! The mirror is a folder behind a small web server.
use ed25519_dalek::SigningKey;
use kermanich_release::{FOR_INDEX, FOR_RELEASE, sum};
use kermanich_sign::{Public, sign};
use std::{
    fs,
    io::{Read, Write},
    net::TcpListener,
    path::{Path, PathBuf},
    process::{Command, Output},
};

fn key(n: u8) -> SigningKey {
    SigningKey::from_bytes(&[n; 32])
}
struct Mirror {
    folder: PathBuf,
    address: String,
}
impl Drop for Mirror {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.folder);
    }
}
impl Mirror {
    fn new(name: &str) -> Mirror {
        let folder = std::env::temp_dir().join(format!("kerm-mirror-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir_all(folder.join("www")).unwrap();
        let (l, www) = (TcpListener::bind("127.0.0.1:0").unwrap(), folder.join("www"));
        let address = format!("http://{}", l.local_addr().unwrap());
        std::thread::spawn(move || {
            for mut s in l.incoming().flatten() {
                let (mut head, mut b) = (vec![], [0]);
                while !head.ends_with(b"\r\n\r\n") && s.read(&mut b).is_ok_and(|n| n == 1) {
                    head.push(b[0]);
                }
                let head = String::from_utf8_lossy(&head).into_owned();
                let path = head.split(' ').nth(1).unwrap_or_default().trim_start_matches('/');
                let (code, body) = match fs::read(www.join(path)) {
                    Ok(b) => ("200 yes", b),
                    Err(_) => ("404 no", vec![]),
                };
                let head =
                    format!("HTTP/1.1 {code}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n", body.len());
                let _ = s.write_all(head.as_bytes()).and_then(|()| s.write_all(&body));
            }
        });
        Mirror { folder, address }
    }
    fn signed(&self, at: &str, text: &str, purpose: &str, by: u8) {
        let p = self.folder.join("www").join(at);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, text).unwrap();
        fs::write(format!("{}.sig", p.display()), sign(text.as_bytes(), purpose, &key(by))).unwrap();
    }
    fn release(&self, version: &str, files: &[(&str, &[u8])], by: u8) {
        self.release_with(version, files, by, "");
    }
    /// An image for both kinds of servers, as a registry without a login gives it out. Its name.
    fn image(&self) -> String {
        let put = |what: &str, b: String| {
            let d = format!("sha256:{}", sum(b.as_bytes()));
            let p = self.folder.join("www/v2/envoyproxy/envoy").join(what);
            fs::create_dir_all(&p).unwrap();
            fs::write(p.join(&d), &b).unwrap();
            serde_json::json!({"digest": d, "size": b.len()})
        };
        let one = |cpu: &str| {
            let (config, layer) =
                (put("blobs", format!("{{\"for\": \"{cpu}\"}}")), put("blobs", cpu.repeat(99)));
            let mut m =
                put("manifests", serde_json::json!({"config": config, "layers": [layer]}).to_string());
            m["platform"] = serde_json::json!({"os": "linux", "architecture": cpu});
            m
        };
        let all = serde_json::json!({"manifests": [one("amd64"), one("arm64")]});
        format!(
            "docker.io/envoyproxy/envoy@{}",
            put("manifests", all.to_string())["digest"].as_str().unwrap()
        )
    }
    fn release_with(&self, version: &str, files: &[(&str, &[u8])], by: u8, more: &str) {
        let dir = self.folder.join("www").join(format!("v{version}"));
        fs::create_dir_all(&dir).unwrap();
        let mut t = format!(
            "kermanich release 1\nversion {version}\nmade 2026-12-20\ncompiler rustc 1.100.1\ncommit core {}\n",
            "ab".repeat(20)
        );
        for (n, b) in files {
            t += &format!("file {} {} {n}\n", sum(b), b.len());
            fs::write(dir.join(n), b).unwrap();
        }
        t += more;
        self.signed(&format!("v{version}/release.txt"), &t, FOR_RELEASE, by);
    }
    fn index(&self, number: u64, lines: &str) {
        let t = format!("kermanich index 1\nnumber {number}\nmade 2026-12-20\nuntil 2999-01-01\n{lines}");
        self.signed("index.txt", &t, FOR_INDEX, 1);
    }
    fn run(&self, args: &str) -> (i32, String, String) {
        let keys = |n| Public::from_key(&key(n)).line();
        let args = args.replace("<at>", &self.folder.display().to_string());
        let o: Output = Command::new(env!("CARGO_BIN_EXE_kermanich"))
            .args(args.split(' '))
            .env("KERMANICH_TEST_KEYS", format!("main {}\nspare {}\n", keys(1), keys(2)))
            .env("KERMANICH_MIRROR", &self.address)
            .env("KERMANICH_REMOTE", self.folder.join("config"))
            .output()
            .unwrap();
        let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
        (o.status.code().unwrap(), text(&o.stdout), text(&o.stderr))
    }
}
fn has(p: &Path) -> Vec<String> {
    let mut l: Vec<String> =
        fs::read_dir(p).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
    l.sort();
    l
}

#[test]
fn a_release_for_a_machine_without_internet() {
    let m = Mirror::new("get");
    let (arm, amd) = ("kermanich-0.3.0-linux-arm64.tar.gz", "kermanich-0.3.0-linux-amd64.tar.gz");
    let (s3, s3_arm) = ("versitygw_v9.9.9_Linux_x86_64.tar.gz", "versitygw_v9.9.9_Linux_arm64.tar.gz");
    let json = "kermanich-0.3.0.spdx.json";
    m.release("0.3.0", &[(arm, b"arm"), (amd, b"amd"), (s3, b"s3"), (s3_arm, b"for arm"), (json, b"{}")], 1);
    m.index(3, "newest 0.3.0\nversion 0.2.0\nversion 0.3.0\nwithdrawn 0.2.0 use 0.3.0 why it loses logs\n");

    let (code, out, _) = m.run("release list");
    assert_eq!(code, 0);
    assert!(out.starts_with("0.3.0  newest\n0.2.0  taken back: it loses logs. Use 0.3.0\n"), "{out}");
    let (code, out, err) = m.run("release get --for linux-arm64 --to <at>/usb");
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("kermanich setup --from"), "{out}");
    assert_eq!(has(&m.folder.join("usb/v0.3.0")), [arm, "release.txt", "release.txt.sig"]);
    let (code, out, _) = m.run("release check <at>/usb/v0.3.0");
    assert!(code == 0 && out.contains("1 of its 5 files are here"), "{out}");
    let (_, out, _) = m.run("--json release check <at>/usb/v0.3.0");
    assert!(out.contains("\"version\": \"0.3.0\""), "{out}");

    // Few need it, so it comes only when somebody asks. The release says what it is called.
    let (code, _, err) = m.run("release get --for linux-arm64 --backup-server --to <at>/usb");
    assert_eq!(code, 0, "{err}");
    assert_eq!(has(&m.folder.join("usb/v0.3.0")), [arm, "release.txt", "release.txt.sig", s3_arm]);
    let (code, _, err) = m.run("release get --backup-server --to <at>/both");
    assert_eq!(code, 0, "{err}");
    assert_eq!(has(&m.folder.join("both/v0.3.0")), [amd, arm, "release.txt", "release.txt.sig", s3_arm, s3]);

    fs::write(m.folder.join("usb/v0.3.0").join(arm), "evil").unwrap();
    let (code, _, err) = m.run("release check <at>/usb/v0.3.0");
    assert!(code == 1 && err.contains("4 bytes instead of 3"), "{err}");

    // Taken back, an old list, and a stranger.
    let (code, _, err) = m.run("release get 0.2.0 --to <at>/old");
    assert!(code == 1 && err.contains("taken back: it loses logs") && err.contains("use 0.3.0"), "{err}");
    m.index(2, "newest 0.2.0\nversion 0.2.0\n");
    let (code, _, err) = m.run("release get --to <at>/old");
    assert!(code == 1 && err.contains("somebody shows an old one"), "{err}");
    m.release("0.3.0", &[(arm, b"evil"), (amd, b"evil")], 7);
    let (code, _, err) = m.run("release get 0.3.0 --to <at>/stranger");
    assert!(code == 1 && err.contains("may not sign releases"), "{err}");
    assert!(!m.folder.join("stranger/v0.3.0").exists());
}
/// The machine for backups takes its S3 program out of the folder that somebody carried there.
#[test]
fn the_backup_server_comes_from_the_same_folder() {
    let m = Mirror::new("keeper");
    let names = ["x86_64", "arm64"].map(|cpu| format!("versitygw_v1.12.0_Linux_{cpu}.tar.gz"));
    let folder = m.folder.join("www/v0.3.0");
    // The folder for the backups is not there, so nothing begins on this machine.
    let setup = || m.run("backup-server setup --name keeper.test --at <at>/none --from <at>/www/v0.3.0");
    m.release("0.3.0", &[(&names[0], b"s3"), (&names[1], b"s3")], 1);
    let (code, _, err) = setup();
    assert!(code == 1 && !err.contains("release") && !err.contains("instead of"), "{err}");
    names.iter().for_each(|n| fs::write(folder.join(n), "evil").unwrap());
    let (code, _, err) = setup();
    assert!(code == 1 && err.contains("4 bytes instead of 2"), "{err}");
    m.release("0.3.0", &[(&names[0], b"s3"), (&names[1], b"s3")], 7);
    let (code, _, err) = setup();
    assert!(code == 1 && err.contains("may not sign releases"), "{err}");
}
/// We do not give out the image of the proxy. Whoever carries a release to a machine without internet gets it on the way.
#[test]
fn the_image_of_the_proxy_comes_along() {
    let m = Mirror::new("proxy");
    let (arm, amd) = ("kermanich-0.3.0-linux-arm64.tar.gz", "kermanich-0.3.0-linux-amd64.tar.gz");
    let image = m.image();
    m.release_with("0.3.0", &[(arm, b"arm"), (amd, b"amd")], 1, &format!("proxy {image}\n"));
    m.index(3, "newest 0.3.0\nversion 0.3.0\n");
    let usb = m.folder.join("usb/v0.3.0");
    let get = |from: &str| m.run(&format!("release get --for linux-arm64 --to <at>/usb --registry {from}"));

    // A registry that has no such image. The programs are there all the same, and the text says what is not.
    let (code, _, err) = get(&format!("{}/elsewhere", m.address));
    assert!(
        code == 1 && err.contains("does not have elsewhere/envoyproxy/envoy") && err.contains("--registry"),
        "{err}"
    );
    assert!(err.contains("is complete except for this image") && err.contains("Route"), "{err}");
    assert_eq!(has(&usb), [arm, "proxy.part", "release.txt", "release.txt.sig"]);
    let (code, out, _) = m.run("release check <at>/usb/v0.3.0");
    assert!(code == 0 && out.contains("image of the proxy for linux-arm64 is not here"), "{out}");

    let (code, _, err) = get(&m.address);
    assert_eq!(code, 0, "{err}");
    assert_eq!(has(&usb), [arm, "proxy-linux-arm64.tar", "release.txt", "release.txt.sig"]);
    let (code, out, _) = m.run("release check <at>/usb/v0.3.0");
    assert!(code == 0 && out.contains("is here, unchanged: proxy-linux-arm64.tar"), "{out}");
    let (_, out, _) = m.run("--json release check <at>/usb/v0.3.0");
    assert!(out.contains("\"proxy-linux-arm64.tar\""), "{out}");

    // Something else under its name is not carried into an installation.
    fs::write(usb.join("proxy-linux-arm64.tar"), "evil").unwrap();
    let (code, _, err) = m.run("release check <at>/usb/v0.3.0");
    assert!(code == 1 && err.contains("is not the proxy of this release"), "{err}");
}
#[test]
fn programs_that_nobody_signed_need_a_word() {
    let m = Mirror::new("unsigned");
    fs::create_dir_all(m.folder.join("mine")).unwrap();
    let (code, _, err) = m.run("upgrade --from <at>/mine");
    assert!(code == 1 && err.contains("nobody has signed") && err.contains("--unsigned"), "{err}");
    let (code, _, err) = m.run("upgrade --from <at>/mine --unsigned");
    assert!(code == 1 && err.contains("manifest.json is missing"), "{err}");
    // A signature that is wrong is not the same as none, and no word helps.
    m.release("0.3.0", &[("a", b"x")], 7);
    let (code, _, err) = m.run("upgrade --from <at>/www/v0.3.0 --unsigned");
    assert!(code == 1 && err.contains("may not sign releases"), "{err}");
}
/// The program of another release goes on by itself, with the same words.
#[test]
fn the_new_program_takes_over() {
    let m = Mirror::new("over");
    let dir = m.folder.join("in");
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("kermanich"),
        "#!/bin/sh\necho \"new: $*\"\ntest -f \"${0%/*}/proxy.tar\" || exit 8\nexit 7\n",
    )
    .unwrap();
    fs::write(
        dir.join("manifest.json"),
        r#"{"program": {"release": 3, "name": "0.3.0", "format": 2}, "cpu": "x", "sums": {}}"#,
    )
    .unwrap();
    Command::new("chmod").arg("755").arg(dir.join("kermanich")).status().unwrap();
    let to = m.folder.join("a.tgz");
    assert!(
        Command::new("tar").arg("-czf").arg(&to).arg("-C").arg(&dir).arg(".").status().unwrap().success()
    );
    let b = fs::read(to).unwrap();
    let kind = kermanich_release::here();
    // On a Mac there are no programs for this kind, and the command says where to run it.
    let name =
        format!("kermanich-0.3.0-{}.tar.gz", if kind.starts_with("linux") { &kind } else { "linux-arm64" });
    m.release_with("0.3.0", &[(&name, &b)], 1, &format!("proxy {}\n", m.image()));
    let (code, _, err) =
        m.run(&format!("release get 0.3.0 --for {} --to <at>/usb --registry {}", &name[16..27], m.address));
    assert_eq!(code, 0, "{err}");
    // A folder with another release than the one that was named.
    let (code, _, err) = m.run("upgrade --plan --version 0.3.1 --from <at>/www/v0.3.0");
    assert!(code == 1 && err.contains("has release 0.3.0, not 0.3.1"), "{err}");
    let (code, out, err) = m.run("upgrade --plan --from <at>/usb/v0.3.0 --patience 5");
    if kind.starts_with("linux") {
        let from = m.folder.join("usb/v0.3.0");
        assert_eq!(
            (code, out),
            (7, format!("new: upgrade --plan --patience 5 --from {}\n", from.display())),
            "{err}"
        );
    } else {
        assert!(code == 1 && err.contains("run it on one of the servers"), "{err}");
    }
}
