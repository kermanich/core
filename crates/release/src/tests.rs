//! With a small web server that can be made to lie: other content, half of a file, old lists.
use crate::*;
use ed25519_dalek::SigningKey;
use kermanich_sign::{Public, sign};
use std::{
    collections::BTreeMap,
    fs,
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    sync::{Arc, Mutex},
};

const TODAY: &str = "2026-12-22";
fn key(n: u8) -> SigningKey {
    SigningKey::from_bytes(&[n; 32])
}
fn line(n: u8) -> String {
    Public::from_key(&key(n)).line()
}
fn print(n: u8) -> String {
    Public::from_key(&key(n)).fingerprint()
}
fn trust() -> Trust {
    Trust::read(&format!("# a comment\nmain {}\nspare {}\n", line(1), line(2))).unwrap()
}
fn v(t: &str) -> Version {
    t.parse().unwrap()
}
fn folder(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("kerm-release-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}
fn index(number: u64, newest: &str, all: &[&str]) -> Index {
    Index {
        number,
        made: "2026-12-20".into(),
        until: "2027-04-19".into(),
        newest: v(newest),
        versions: all.iter().map(|x| v(x)).collect(),
        withdrawn: vec![],
        ended: vec![],
    }
}
fn release(version: &str, files: &[(&str, &[u8])]) -> Release {
    let entry = |(n, b): &(&str, &[u8])| Entry { name: n.to_string(), size: b.len() as u64, sum: sum(b) };
    Release {
        version: v(version),
        made: "2026-12-20".into(),
        compiler: "rustc 1.100.1 (0123abcd 2026-11-01)".into(),
        commits: BTreeMap::from([("core".into(), "ab".repeat(20))]),
        files: files.iter().map(entry).collect(),
        proxy: None,
    }
}

type Files = Arc<Mutex<BTreeMap<String, Vec<u8>>>>;
/// Also says what was asked for.
struct Web {
    files: Files,
    asked: Arc<Mutex<Vec<String>>>,
    /// Bytes after which every answer breaks off.
    cut: Arc<Mutex<Option<usize>>>,
    address: String,
}
impl Web {
    fn new() -> Web {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", l.local_addr().unwrap());
        let w =
            Web { files: Default::default(), asked: Default::default(), cut: Default::default(), address };
        let (files, asked, cut) = (w.files.clone(), w.asked.clone(), w.cut.clone());
        std::thread::spawn(move || {
            for s in l.incoming().flatten() {
                answer(s, &files, &asked, *cut.lock().unwrap());
            }
        });
        w
    }
    fn at(&self) -> Where {
        Where::new(Some(&self.address)).unwrap()
    }
    fn put(&self, name: &str, b: &[u8]) {
        self.files.lock().unwrap().insert(format!("/{name}"), b.into());
    }
    fn index(&self, i: &Index, by: u8) {
        let t = i.text();
        self.put(INDEX, t.as_bytes());
        self.put("index.txt.sig", sign(t.as_bytes(), FOR_INDEX, &key(by)).as_bytes());
    }
    fn release(&self, r: &Release, files: &[(&str, &[u8])], by: u8) {
        let (t, dir) = (r.text(), format!("v{}", r.version));
        self.put(&format!("{dir}/{RELEASE}"), t.as_bytes());
        self.put(&format!("{dir}/release.txt.sig"), sign(t.as_bytes(), FOR_RELEASE, &key(by)).as_bytes());
        files.iter().for_each(|(n, b)| self.put(&format!("{dir}/{n}"), b));
    }
}
fn answer(mut s: TcpStream, files: &Files, asked: &Mutex<Vec<String>>, cut: Option<usize>) {
    let (mut head, mut b) = (vec![], [0]);
    while !head.ends_with(b"\r\n\r\n") && s.read(&mut b).is_ok_and(|n| n == 1) {
        head.push(b[0]);
    }
    let head = String::from_utf8_lossy(&head).into_owned();
    let path = head.split(' ').nth(1).unwrap_or_default().to_owned();
    let from = head.lines().find_map(|l| l.to_lowercase().strip_prefix("range: bytes=").map(str::to_owned));
    let from: usize = from.and_then(|r| r.trim_end_matches('-').parse().ok()).unwrap_or(0);
    asked.lock().unwrap().push(format!("{path} {from}"));
    let Some(all) = files.lock().unwrap().get(&path).cloned() else {
        let _ = s.write_all(b"HTTP/1.1 404 no\r\ncontent-length: 0\r\nconnection: close\r\n\r\n");
        return;
    };
    let rest = &all[from.min(all.len())..];
    let code = if from > 0 { "206 part" } else { "200 yes" };
    let range = format!("content-range: bytes {from}-{}/{}\r\n", all.len().saturating_sub(1), all.len());
    let head =
        format!("HTTP/1.1 {code}\r\ncontent-length: {}\r\n{range}connection: close\r\n\r\n", rest.len());
    let _ = s.write_all(head.as_bytes());
    let _ = s.write_all(&rest[..cut.unwrap_or(rest.len()).min(rest.len())]);
}
fn silent(_: String) {}

#[test]
fn versions() {
    assert!(v("0.3.10") > v("0.3.9") && v("0.10.0") > v("0.9.9"));
    for bad in [
        "",
        "0.3",
        "1.0.0",
        "0.3.0.1",
        "0.03.0",
        "0.3.0-dev",
        "0.3.-1",
        "0.3.+1",
        " 0.3.0",
        "0.3.9999999",
        "v0.3.0",
    ] {
        assert!(bad.parse::<Version>().is_err(), "{bad}");
    }
}
#[test]
fn both_files_come_back_as_they_were() {
    let mut r = release("0.3.0", &[("a.tar.gz", b"x"), ("b", b"")]);
    assert_eq!(Release::read(r.text().as_bytes()).unwrap(), r);
    r.proxy = Some(format!("docker.io/envoyproxy/envoy@sha256:{}", "ab".repeat(32)));
    assert_eq!(Release::read(r.text().as_bytes()).unwrap(), r);
    let mut i = index(7, "0.3.1", &["0.2.0", "0.3.0", "0.3.1"]);
    i.withdrawn =
        vec![Withdrawn { version: v("0.3.0"), instead: v("0.3.1"), why: "it loses logs, sorry".into() }];
    i.ended = vec![print(1)];
    assert_eq!(Index::read(i.text().as_bytes()).unwrap(), i);
}
#[test]
fn a_file_with_anything_odd_is_refused_whole() {
    let good = release("0.3.0", &[("a", b"x")]).text();
    let file = good.lines().last().unwrap();
    for bad in [
        "".into(),
        good.trim_end().to_owned(),
        good.replace("release 1", "release 2"),
        good.replace("version 0.3.0\n", ""),
        good.replace("version 0.3.0\n", "version 0.3.0\nversion 0.4.0\n"),
        good.replace("made 2026-12-20", "made 2026-13-20"),
        good.replace("commit core ab", "commit core AB"),
        format!("{good}{file}\n"),
        format!("{good}more things\n"),
        format!("{good}\n"),
        good.replace(" a\n", " ../a\n"),
        good.replace(" a\n", " .a\n"),
        good.replace(" a\n", " a b\n"),
        good.replace(" a\n", " \n"),
        good.replace(" a\n", " a\r\n"),
        format!("{good}proxy docker.io/envoyproxy/envoy:v1\n"),
        format!("{good}proxy docker.io/../envoy@sha256:{}\n", "ab".repeat(32)),
        format!("{good}proxy a.example/b@sha256:{0}\nproxy a.example/c@sha256:{0}\n", "ab".repeat(32)),
    ] {
        assert!(Release::read(bad.as_bytes()).is_err(), "{bad}");
    }
    let good = index(7, "0.3.0", &["0.3.0"]).text();
    for bad in [
        good.replace("newest 0.3.0", "newest 0.4.0"),
        format!("{good}withdrawn 0.3.0 use 0.2.0 why no\n"),
        format!("{good}withdrawn 0.3.0\n"),
        good.replace("number 7", "number -7"),
    ] {
        assert!(Index::read(bad.as_bytes()).is_err(), "{bad}");
    }
}
#[test]
fn only_the_right_signature_counts() {
    let t = release("0.3.0", &[("a", b"x")]).text();
    let b = t.as_bytes();
    let by = |n: u8, what: &str| sign(b, what, &key(n));
    assert!(trust().release(b, by(1, FOR_RELEASE).as_bytes(), Some(v("0.3.0"))).is_ok());
    assert!(trust().release(b, by(2, FOR_RELEASE).as_bytes(), None).is_ok());
    let code = |r: Result<Release, _>| -> String {
        r.map(drop).map_err(|f: kermanich_proto::Fault| f.code).unwrap_err()
    };
    // A stranger, a signature for something else, for other bytes, and none at all.
    assert_eq!(code(trust().release(b, by(3, FOR_RELEASE).as_bytes(), None)), "BadSignature");
    assert_eq!(code(trust().release(b, by(1, FOR_INDEX).as_bytes(), None)), "BadSignature");
    assert_eq!(code(trust().release(b, by(1, "git").as_bytes(), None)), "BadSignature");
    let other = t.replace("0.3.0", "0.4.0");
    assert_eq!(code(trust().release(other.as_bytes(), by(1, FOR_RELEASE).as_bytes(), None)), "BadSignature");
    assert_eq!(code(trust().release(b, b"", None)), "BadSignature");
    // A good, old release where a new one was asked for.
    assert_eq!(code(trust().release(b, by(1, FOR_RELEASE).as_bytes(), Some(v("0.4.0")))), "OtherVersion");
    assert!(trust().without(&[print(1)]).release(b, by(1, FOR_RELEASE).as_bytes(), None).is_err());
    // A build without keys takes nothing, and not everything.
    let f = Trust::read("# none\n").unwrap().release(b, by(1, FOR_RELEASE).as_bytes(), None).unwrap_err();
    assert!(f.text.contains("no key"), "{f:?}");
}
#[test]
fn nobody_leads_a_machine_back() {
    let (w, d) = (Web::new(), folder("seen"));
    let seen = Seen::new(&d);
    let ask = || w.at().index(&trust(), &seen, TODAY);
    w.index(&index(7, "0.3.0", &["0.2.0", "0.3.0"]), 1);
    assert_eq!(ask().unwrap().newest, v("0.3.0"));
    assert!(ask().is_ok(), "the same again");
    // An older one with a good signature.
    w.index(&index(6, "0.2.0", &["0.2.0"]), 1);
    let f = ask().unwrap_err();
    assert!(f.code == "OldIndex" && f.fix.contains("--version"), "{f:?}");
    // On a new machine only the end date can tell.
    let new = Seen::new(&folder("new"));
    assert!(w.at().index(&trust(), &new, TODAY).is_ok());
    assert!(w.at().index(&trust(), &new, "2027-04-19").is_ok(), "the last day");
    assert_eq!(w.at().index(&trust(), &new, "2027-04-20").unwrap_err().code, "OldIndex");
    // A damaged memory is not an empty one.
    fs::write(d.join("releases-seen"), "seven\n").unwrap();
    assert!(ask().is_err());
}
#[test]
fn the_spare_key_ends_a_stolen_one() {
    let (w, d) = (Web::new(), folder("stolen"));
    let seen = Seen::new(&d);
    let ask = || w.at().index(&trust(), &seen, TODAY);
    // The thief uses up the numbers, and tries to end the spare key.
    let mut bad = index(u64::MAX, "0.9.0", &["0.9.0"]);
    bad.ended = vec![print(2)];
    w.index(&bad, 1);
    assert!(ask().is_ok() && seen.ended().unwrap().is_empty());
    let mut good = index(8, "0.3.0", &["0.3.0"]);
    good.ended = vec![print(1)];
    w.index(&good, 2);
    assert_eq!(ask().unwrap().newest, v("0.3.0"));
    assert_eq!(seen.ended().unwrap(), [print(1)]);
    assert_eq!(ask().unwrap().number, 8, "the same again");
    w.index(&bad, 1);
    assert_eq!(ask().unwrap_err().code, "BadSignature");
}
#[test]
fn what_comes_next() {
    let mut i = index(1, "0.5.0", &["0.2.0", "0.3.0", "0.3.1", "0.3.2", "0.4.0", "0.5.0"]);
    // One release at a time, and its last repair.
    assert_eq!(i.after(v("0.2.0")), Some(v("0.3.2")));
    assert_eq!(i.after(v("0.3.1")), Some(v("0.4.0")));
    assert_eq!(i.after(v("0.5.0")), None);
    assert_eq!(i.after(v("0.9.0")), None);
    // One that the owner has held back: it is on the list, and not the newest.
    let mut held = i.clone();
    held.versions.push(v("0.5.1"));
    assert_eq!(held.after(v("0.5.0")), None);
    i.withdrawn = vec![Withdrawn { version: v("0.4.0"), instead: v("0.3.2"), why: "x".into() }];
    assert_eq!(i.after(v("0.3.1")), Some(v("0.3.2")));
    let f = i.allows(v("0.4.0")).unwrap_err();
    assert!(f.text.contains("taken back: x") && f.fix.contains("0.3.2"), "{f:?}");
}

fn archive(d: &std::path::Path) -> Vec<u8> {
    fs::create_dir_all(d.join("in")).unwrap();
    // Random enough that it stays large when it is packed.
    let noise: Vec<u8> =
        (0..200_000u64).flat_map(|n| sum(&n.to_le_bytes()).into_bytes().into_iter().take(1)).collect();
    fs::write(d.join("in/kermanich"), noise).unwrap();
    let ok = std::process::Command::new("tar")
        .arg("-czf")
        .arg(d.join("a"))
        .arg("-C")
        .arg(d.join("in"))
        .arg(".")
        .status();
    assert!(ok.unwrap().success());
    fs::read(d.join("a")).unwrap()
}
#[test]
fn a_release_is_fetched_checked_and_unpacked() {
    let (w, d) = (Web::new(), folder("get"));
    let a = archive(&d);
    let name = server_file(v("0.3.0"), "linux-arm64");
    let files = [(name.as_str(), a.as_slice())];
    let r = release("0.3.0", &files);
    w.release(&r, &files, 1);
    let store = Store::new(d.join("store")).unwrap();
    let get = |t: &Trust| store.get(&w.at(), t, v("0.3.0"), std::slice::from_ref(&name), &mut silent);

    // A line that breaks. What is there stays, and the next try goes on from it.
    *w.cut.lock().unwrap() = Some(50_000);
    assert!(a.len() > 50_000);
    w.asked.lock().unwrap().clear();
    assert!(get(&trust()).is_err());
    assert!(!d.join("store/v0.3.0").join(RELEASE).exists(), "half a folder does not look like a release");
    *w.cut.lock().unwrap() = None;
    let f = get(&trust()).unwrap();
    assert!(w.asked.lock().unwrap().iter().any(|q| q == &format!("/v0.3.0/{name} 50000")), "it went on");
    assert_eq!(f.servers(), ["linux-arm64"]);
    f.unpack(&name, &d.join("out")).unwrap();
    assert_eq!(fs::read(d.join("out/kermanich")).unwrap(), fs::read(d.join("in/kermanich")).unwrap());

    // It lies there, so nothing is fetched but the list.
    w.asked.lock().unwrap().clear();
    get(&trust()).unwrap();
    assert_eq!(w.asked.lock().unwrap().len(), 2);

    // Somebody changes the folder afterwards.
    let mut other = a.clone();
    other[60_000] ^= 1;
    fs::write(f.at.join(&name), &other).unwrap();
    assert!(f.unpack(&name, &d.join("out2")).unwrap_err().text.contains("not the file that was signed"));
    assert!(!d.join("out2").exists());
    // And fetching brings the right one back.
    get(&trust()).unwrap().unpack(&name, &d.join("out2")).unwrap();
}
#[test]
fn a_lying_server_gets_nothing_in() {
    let (w, d) = (Web::new(), folder("lie"));
    let (name, good) = (server_file(v("0.3.0"), "linux-amd64"), vec![7; 3000]);
    let files = [(name.as_str(), good.as_slice())];
    let get = |n: &str| {
        let store = Store::new(d.join(n)).unwrap();
        let r = store.get(&w.at(), &trust(), v("0.3.0"), std::slice::from_ref(&name), &mut silent);
        assert!(r.is_ok() || !d.join(n).join("v0.3.0").join(&name).exists());
        r.map(drop)
    };
    w.release(&release("0.3.0", &files), &files, 1);
    get("good").unwrap();
    // Other bytes of the same length, fewer, and many more.
    w.put(&format!("v0.3.0/{name}"), &[8; 3000]);
    assert!(get("other").unwrap_err().text.contains("not the file that was signed"));
    w.put(&format!("v0.3.0/{name}"), &[7; 2000]);
    assert!(get("less").unwrap_err().text.contains("2000 bytes instead of 3000"));
    w.put(&format!("v0.3.0/{name}"), &[7; 9000]);
    assert!(get("more").is_err());
    // What a broken try left does not spoil the next one.
    w.put(&format!("v0.3.0/{name}"), &good);
    fs::create_dir_all(d.join("mixed/v0.3.0")).unwrap();
    for f in ["mixed", "mixed/v0.3.0"] {
        fs::set_permissions(d.join(f), fs::Permissions::from_mode(0o700)).unwrap();
    }
    fs::write(d.join("mixed/v0.3.0").join(format!("{name}.part")), [9; 1000]).unwrap();
    get("mixed").unwrap();
    // The list is signed by a stranger, or an older release lies under the new name.
    w.release(&release("0.3.0", &files), &files, 3);
    assert_eq!(get("stranger").unwrap_err().code, "BadSignature");
    let old = release("0.2.0", &files).text();
    w.put("v0.3.0/release.txt", old.as_bytes());
    w.put("v0.3.0/release.txt.sig", sign(old.as_bytes(), FOR_RELEASE, &key(1)).as_bytes());
    assert_eq!(get("old").unwrap_err().code, "OtherVersion");
    // A file without an end.
    w.put("v0.3.0/release.txt", &vec![b'a'; 3 << 20]);
    assert!(get("large").is_err());
}
#[test]
fn a_folder_is_a_release_only_with_both_files() {
    let d = folder("half");
    assert!(Folder::open(&d, &trust()).unwrap().is_none());
    let t = release("0.3.0", &[("a", b"x")]).text();
    fs::write(d.join(RELEASE), &t).unwrap();
    assert!(Folder::open(&d, &trust()).is_err(), "without its signature");
    fs::write(d.join("release.txt.sig"), sign(t.as_bytes(), FOR_RELEASE, &key(1))).unwrap();
    let f = Folder::open(&d, &trust()).unwrap().unwrap();
    assert!(f.there().is_empty() && f.read("a").is_err());
    fs::write(d.join("a"), "x").unwrap();
    assert_eq!((f.there(), f.read("a").unwrap()), (vec!["a"], b"x".to_vec()));
    assert!(f.read("release.txt").is_err(), "only what the list names");
}
#[test]
fn others_may_not_write_where_we_unpack() {
    let d = folder("open");
    fs::set_permissions(&d, fs::Permissions::from_mode(0o777)).unwrap();
    assert!(Store::new(d).is_err());
}
#[test]
fn addresses() {
    assert!(Where::new(None).is_ok());
    for bad in ["file:///x", "https://", "x", "https://a b", "-o/etc/passwd"] {
        assert!(Where::new(Some(bad)).is_err(), "{bad}");
    }
}
#[test]
fn the_keys_of_this_build_can_be_read() {
    Trust::built_in().unwrap();
}

#[test]
fn a_page_with_https_cannot_send_us_to_one_without() {
    let ways = |url: &str| {
        let all: Vec<_> =
            crate::fetch::curl(url).get_args().map(|a| a.to_string_lossy().into_owned()).collect();
        let after = |o: &str| all[all.iter().position(|a| a == o).unwrap() + 1].clone();
        (after("--proto"), after("--proto-redir"))
    };
    assert_eq!(ways("https://example.com/x"), ("=https".into(), "=https".into()));
    // A mirror in the own network, because every file is signed.
    assert_eq!(ways("http://192.0.2.1/x"), ("=http,https".into(), "=http,https".into()));
}
/// The `curl` of Debian 13 says 0 when a server that limits us names a moment that is hours away.
#[test]
fn an_answer_that_refuses_is_no_download() {
    use std::os::unix::process::ExitStatusExt;
    let ended = |code: i32, said: &str| {
        let status = std::process::ExitStatus::from_raw(code << 8);
        crate::fetch::ended(&std::process::Output { status, stdout: vec![], stderr: said.into() })
    };
    let refused = "curl: (22) The requested URL returned error: 429";
    assert_eq!(ended(0, &format!("{refused}\n\n429")), (429, Some(refused.into())));
    assert_eq!(ended(22, &format!("{refused}\n\n429")), (429, Some(refused.into())));
    assert_eq!(ended(0, "\n503"), (503, Some("the server answered with 503".into())));
    assert_eq!(ended(0, "\n200"), (200, None));
    assert_eq!(ended(0, "\n206"), (206, None));
    // It never got as far as an answer.
    assert_eq!(ended(6, "curl: (6) no such host\n\n000"), (0, Some("curl: (6) no such host".into())));
    assert!(ended(127, "").1.is_some());
}
