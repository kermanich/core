//! The image of the proxy, from a small registry that behaves as Docker Hub does, or worse.
use crate::image::*;
use kermanich_proto::Fault;
use std::{
    collections::BTreeMap,
    fs,
    io::{Read, Write},
    net::TcpListener,
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    sync::{Arc, Mutex},
};

#[derive(Default)]
struct State {
    blobs: BTreeMap<String, Vec<u8>>,
    /// Path, first byte, and whether a ticket came along.
    asked: Vec<(String, usize, bool)>,
    /// Layers that it still gives out before it limits us.
    left: Option<usize>,
    /// Bytes after which every layer breaks off.
    cut: Option<usize>,
    /// It sends everything from the beginning, whatever is asked.
    no_ranges: bool,
}
struct Hub {
    state: Arc<Mutex<State>>,
    address: String,
    image: String,
    folder: PathBuf,
}
fn digest(b: &[u8]) -> String {
    format!("sha256:{}", crate::sum(b))
}
impl Hub {
    fn new(name: &str) -> Hub {
        let folder = std::env::temp_dir().join(format!("kerm-image-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir_all(&folder).unwrap();
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o700)).unwrap();
        let mut blobs = BTreeMap::new();
        let mut put = |b: Vec<u8>| {
            let v = serde_json::json!({"digest": digest(&b), "size": b.len()});
            blobs.insert(digest(&b), b);
            v
        };
        let shared = put(vec![7; 30_000]);
        let mut all = vec![];
        for cpu in ["amd64", "arm64"] {
            let config = put(format!(r#"{{"architecture": "{cpu}"}}"#).into());
            let layers = [shared.clone(), put(cpu.repeat(20_000).into())];
            let m = serde_json::json!({"schemaVersion": 2, "config": config, "layers": layers});
            let mut m = put(m.to_string().into());
            m["platform"] = serde_json::json!({"os": "linux", "architecture": cpu});
            all.push(m);
        }
        let index = put(serde_json::json!({"schemaVersion": 2, "manifests": all}).to_string().into());
        let image = format!("docker.io/envoyproxy/envoy@{}", index["digest"].as_str().unwrap());
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", l.local_addr().unwrap());
        let state = Arc::new(Mutex::new(State { blobs, ..State::default() }));
        let (s, at) = (state.clone(), address.clone());
        std::thread::spawn(move || {
            for mut c in l.incoming().flatten() {
                let (mut head, mut b) = (vec![], [0]);
                while !head.ends_with(b"\r\n\r\n") && c.read(&mut b).is_ok_and(|n| n == 1) {
                    head.push(b[0]);
                }
                let _ = c.write_all(&answer(&String::from_utf8_lossy(&head), &at, &mut s.lock().unwrap()));
            }
        });
        Hub { state, address, image, folder }
    }
    fn get(&self, kinds: &[&str]) -> Result<(), Fault> {
        let from = Registry::new(&format!("{}/hub/", self.address)).unwrap();
        let kinds: Vec<String> = kinds.iter().map(|k| (*k).to_owned()).collect();
        fetch(&self.image, Some(&from), &kinds, &self.folder, &mut |_| {})
    }
    fn check(&self, kind: &str) -> Result<(), Fault> {
        check(&self.folder.join(proxy_file(kind)), &self.image, kind)
    }
    fn there(&self) -> Vec<String> {
        let all = fs::read_dir(&self.folder).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap());
        let mut all: Vec<String> = all.collect();
        all.sort();
        all
    }
    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }
}
fn answer(head: &str, at: &str, s: &mut State) -> Vec<u8> {
    let path = head.split(' ').nth(1).unwrap_or_default().to_owned();
    let line = |k: &str| {
        head.lines()
            .find_map(|l| l.split_once(": ").filter(|x| x.0.eq_ignore_ascii_case(k)).map(|x| x.1.to_owned()))
    };
    let from = line("range").and_then(|r| r.trim_start_matches("bytes=").trim_end_matches('-').parse().ok());
    let from: usize = from.unwrap_or(0);
    let ticket = line("authorization").is_some_and(|a| a == "Bearer good");
    s.asked.push((path.clone(), from, ticket));
    let say = |code: &str, more: &str, b: &[u8]| {
        let h = format!("HTTP/1.1 {code}\r\ncontent-length: {}\r\n{more}connection: close\r\n\r\n", b.len());
        [h.as_bytes(), b].concat()
    };
    if path.starts_with("/token?") {
        let path = path.to_lowercase().replace("%3a", ":").replace("%2f", "/");
        let right = path.contains("scope=repository:hub/envoyproxy/envoy:pull");
        return if right { say("200 yes", "", br#"{"token": "good"}"#) } else { say("400 what", "", b"") };
    }
    if !ticket {
        let ask = format!("www-authenticate: Bearer realm=\"{at}/token\",service=\"hub\"\r\n");
        return say("401 who", &ask, b"");
    }
    let Some(rest) = path.strip_prefix("/v2/hub/envoyproxy/envoy/") else { return say("404 no", "", b"") };
    let (what, digest) = rest.split_once('/').unwrap();
    let Some(b) = s.blobs.get(digest) else { return say("404 no", "", b"") };
    if what == "manifests" {
        return say("200 yes", "", b);
    }
    if let Some(n) = &mut s.left {
        if *n == 0 {
            return say("429 slowly", "retry-after: 21600\r\n", b"");
        }
        *n -= 1;
    }
    let from = if s.no_ranges { 0 } else { from.min(b.len()) };
    let (code, rest) = (if from > 0 { "206 part" } else { "200 yes" }, &b[from..]);
    let range = match from {
        0 => String::new(),
        _ => format!("content-range: bytes {from}-{}/{}\r\n", b.len() - 1, b.len()),
    };
    let mut a = say(code, &range, rest);
    if let Some(cut) = s.cut.filter(|c| *c < rest.len()) {
        a.truncate(a.len() - rest.len() + cut);
    }
    a
}

#[test]
fn both_kinds_come_and_every_part_is_checked() {
    let h = Hub::new("both");
    h.get(&["linux-amd64", "linux-arm64"]).unwrap();
    assert_eq!(h.there(), ["proxy-linux-amd64.tar", "proxy-linux-arm64.tar"], "nothing else is left");
    h.check("linux-amd64").unwrap();
    h.check("linux-arm64").unwrap();
    // One for the other processor is not taken for it, nor the one of another release.
    let amd = h.folder.join("proxy-linux-amd64.tar");
    let e = check(&amd, &h.image, "linux-arm64").unwrap_err();
    assert!(e.text.contains("is not in it"), "{}", e.text);
    let other = format!("docker.io/envoyproxy/envoy@sha256:{}", "ab".repeat(32));
    assert!(check(&amd, &other, "linux-amd64").is_err());
    // What both have came once, and with one ticket.
    let asked = std::mem::take(&mut h.state().asked);
    assert_eq!(asked.iter().filter(|a| a.0.starts_with("/token")).count(), 1);
    assert_eq!(asked.iter().filter(|a| a.0.contains("/blobs/") && a.2).count(), 5);
    // It lies there, so nobody is asked. Somebody changed it, so it comes again.
    h.get(&["linux-amd64"]).unwrap();
    assert!(h.state().asked.is_empty());
    let mut b = fs::read(&amd).unwrap();
    let at = b.windows(5).position(|w| w == b"amd64").unwrap() + 100;
    b[at] ^= 1;
    fs::write(&amd, b).unwrap();
    assert!(h.check("linux-amd64").is_err());
    h.get(&["linux-amd64"]).unwrap();
    h.check("linux-amd64").unwrap();
}
#[test]
fn a_file_without_one_of_its_layers_is_not_whole() {
    let h = Hub::new("less");
    h.get(&["linux-amd64"]).unwrap();
    let to = h.folder.join("proxy-linux-amd64.tar");
    let layer = format!("blobs/sha256/{}", crate::sum(&[7; 30_000]));
    let (old, mut less) = (fs::read(&to).unwrap(), tar::Builder::new(vec![]));
    for e in tar::Archive::new(&old[..]).entries().unwrap() {
        let mut e = e.unwrap();
        let (mut head, name, mut b) = (e.header().clone(), e.path().unwrap().into_owned(), vec![]);
        e.read_to_end(&mut b).unwrap();
        if name.to_str() != Some(layer.as_str()) {
            less.append_data(&mut head, name, &b[..]).unwrap();
        }
    }
    fs::write(&to, less.into_inner().unwrap()).unwrap();
    assert!(h.check("linux-amd64").unwrap_err().text.contains("is not in it"));
}
#[test]
fn a_registry_that_limits_us_is_named_and_the_next_try_goes_on() {
    let h = Hub::new("limit");
    h.state().left = Some(2);
    let begun = std::time::Instant::now();
    let e = h.get(&["linux-amd64"]).unwrap_err();
    assert!(e.text.contains("limits how much") && e.fix.contains("goes on where it stopped"), "{e:?}");
    assert!(begun.elapsed().as_secs() < 60, "nobody waits here for six hours");
    assert_eq!(h.there(), ["proxy.part"], "nothing that looks whole");
    let mut s = h.state();
    (s.left, s.asked) = (None, vec![]);
    drop(s);
    h.get(&["linux-amd64"]).unwrap();
    assert_eq!(
        h.state().asked.iter().filter(|a| a.2 && a.0.contains("/blobs/")).count(),
        1,
        "only what was missing"
    );
    h.check("linux-amd64").unwrap();
}
#[test]
fn a_line_that_breaks_goes_on_in_the_middle() {
    for no_ranges in [false, true] {
        let h = Hub::new(&format!("cut-{no_ranges}"));
        h.state().cut = Some(20_000);
        h.get(&["linux-arm64"]).unwrap_err();
        let mut s = h.state();
        (s.cut, s.no_ranges, s.asked) = (None, no_ranges, vec![]);
        drop(s);
        h.get(&["linux-arm64"]).unwrap();
        h.check("linux-arm64").unwrap();
        assert!(h.state().asked.iter().any(|a| a.1 >= 20_000), "it asked for the rest");
    }
}
/// Whoever sits in between, or a mirror, can only refuse.
#[test]
fn nobody_in_between_changes_a_part() {
    let all: Vec<String> = Hub::new("names").state().blobs.keys().cloned().collect();
    for d in all {
        let h = Hub::new("lie");
        let mut s = h.state();
        let b = s.blobs.get_mut(&d).unwrap();
        // Of the same length, so that only the digest tells.
        b[3] ^= 1;
        drop(s);
        let r = h.get(&["linux-amd64", "linux-arm64"]);
        let e = r.expect_err(&d);
        assert!(e.text.contains("something else than the image"), "{e:?}");
        assert!(
            h.there().iter().all(|n| n == "proxy.part" || h.check("linux-amd64").is_ok()),
            "{:?}",
            h.there()
        );
    }
}
#[test]
fn names_of_registries() {
    for good in [
        "registry.example.com",
        "https://registry.example.com:5000/docker-hub/",
        "http://192.0.2.1:5000",
        "a.example/x/y",
    ] {
        Registry::new(good).unwrap();
    }
    for bad in [
        "",
        "https://",
        "a b",
        "a.example/../x",
        "-o",
        "ftp://a.example",
        "a.example/x?y",
        "user:word@a.example",
    ] {
        assert!(Registry::new(bad).is_err(), "{bad}");
    }
}
