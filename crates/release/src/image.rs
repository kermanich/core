//! The image of the proxy, for machines without internet. We do not pass it on: `kermanich release get` fetches it on
//! the computer of the user, from the registry of its makers or from a mirror, and lays it beside the release.
//!
//! The signed release names the image by its digest, the digest names the manifests, and they name every other part. So
//! whoever sits in between can refuse, and cannot change anything. As with the other files, `curl` does the talking.
use crate::{
    Version, Where, fault,
    fetch::{at, curl, ended, output, private, run},
    sum,
};
use kermanich_proto::Fault;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
};

/// The largest part that the agent takes from a file.
const PART: u64 = 64 << 20;
/// Manifests and configurations are small.
const SMALL: u64 = 4 << 20;
const KINDS: &str = "application/vnd.oci.image.index.v1+json, application/vnd.docker.distribution.manifest.list.v2+json, application/vnd.oci.image.manifest.v1+json, application/vnd.docker.distribution.manifest.v2+json";

/// The file in the folder of a release, for `linux-amd64` or `linux-arm64`.
pub fn proxy_file(kind: &str) -> String {
    format!("proxy-{kind}.tar")
}
/// `docker.io/envoyproxy/envoy@sha256:…`: host, repository and digest.
pub(crate) fn parts(image: &str) -> Option<(&str, &str, &str)> {
    let (name, digest) = image.split_once('@')?;
    let (host, repository) = name.split_once('/')?;
    let good = |s: &str| {
        let odd = s.starts_with(['/', '.', '-']) || s.ends_with('/') || s.contains("..") || s.contains("//");
        !s.is_empty() && !odd && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-/:".contains(&b))
    };
    (good(host) && good(repository) && hex(digest).is_some()).then_some((host, repository, digest))
}
fn hex(digest: &str) -> Option<&str> {
    let d = digest.strip_prefix("sha256:")?;
    (d.len() == 64 && d.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))).then_some(d)
}

/// Where images come from.
#[derive(Clone, Debug, PartialEq)]
pub struct Registry {
    /// `https://` or `http://`
    scheme: &'static str,
    host: String,
    /// Empty, or a path that ends in `/`.
    before: String,
}
impl Registry {
    /// `mirror`: `registry.example.com` or `registry.example.com/docker-hub`. It need not be trusted, so it may also be
    /// plain http, if a person writes that.
    pub fn new(mirror: &str) -> Result<Registry, Fault> {
        let (scheme, rest) = match (mirror.strip_prefix("https://"), mirror.strip_prefix("http://")) {
            (_, Some(r)) => ("http://", r),
            (r, _) => ("https://", r.unwrap_or(mirror)),
        };
        let rest = rest.trim_end_matches('/');
        let (host, before) = rest.split_once('/').unwrap_or((rest, ""));
        let bad = || fault(format!("`{mirror}` is no registry, such as registry.example.com/docker-hub"));
        let good = |s: &str, more: &[u8]| {
            !s.contains("..")
                && !s.contains("//")
                && s.bytes().all(|b| b.is_ascii_alphanumeric() || more.contains(&b))
        };
        if host.is_empty()
            || host.starts_with('-')
            || host.ends_with(':')
            || !good(host, b".-:[]")
            || !good(before, b"._-/")
        {
            return Err(bad());
        }
        let before = if before.is_empty() { String::new() } else { format!("{before}/") };
        Ok(Registry { scheme, host: host.into(), before })
    }
    fn of(host: &str) -> Registry {
        let host = if host == "docker.io" { "registry-1.docker.io" } else { host };
        Registry { scheme: "https://", host: host.into(), before: String::new() }
    }
}

struct Talk<'a> {
    from: &'a Registry,
    repository: &'a str,
    /// Of this user only. What is complete lies here under its checksum, and the rest as `….part`.
    work: &'a Path,
}
struct Answer {
    code: u16,
    /// What `curl` says, if it did not go well.
    why: Option<String>,
    /// How `curl` ended.
    end: i32,
    asks: Option<String>,
}
impl Talk<'_> {
    fn login(&self) -> PathBuf {
        self.work.join("login")
    }
    fn curl(&self, url: &str, more: &[&str]) -> Result<Answer, Fault> {
        let heads = self.work.join("heads");
        let mut c = curl(url);
        // A registry that limits us may name a moment that is hours away. Then a person decides.
        c.args(["--retry-max-time", "60", "-D"]).arg(&heads).args(more).arg(url);
        let o = output(&mut c)?;
        let (code, why) = ended(&o);
        let text = String::from_utf8_lossy(&fs::read(&heads).unwrap_or_default()).into_owned();
        let asks = text.lines().rev().find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.eq_ignore_ascii_case("www-authenticate").then(|| v.trim().to_owned())
        });
        Ok(Answer { code, why, end: o.status.code().unwrap_or(-1), asks })
    }
    fn failed(&self, a: Answer) -> Fault {
        let (host, name) = (&self.from.host, format!("{}{}", self.from.before, self.repository));
        let (text, fix) = match a.code {
            429 => (
                format!("{host} gives out no more for now: it limits how much one address may fetch"),
                "wait some hours and run the same command again. It goes on where it stopped",
            ),
            401 | 403 => (
                format!("{host} refuses to give out {name}"),
                "name a registry that gives it out without a login: --registry",
            ),
            404 => (
                format!("{host} does not have {name} in this version"),
                "look at the name of the registry: --registry",
            ),
            _ => (
                format!("{host}: {}", a.why.unwrap_or_else(|| format!("it answered with {}", a.code))),
                "run the same command again. It goes on where it stopped",
            ),
        };
        Fault::new("Download", text).fix(fix)
    }
    /// Registries send whoever has no login elsewhere for a ticket, also for what everybody may have.
    fn sign_in(&self, a: Answer) -> Result<(), Fault> {
        let asks = a.asks.clone().unwrap_or_default();
        let Some(words) = asks.strip_prefix("Bearer ").or_else(|| asks.strip_prefix("bearer ")) else {
            return Err(self.failed(a));
        };
        let word = |k: &str| {
            let v = words.split_once(&format!("{k}=\""))?.1.split_once('"')?.0;
            Some(v.to_owned())
        };
        let realm = word("realm").filter(|r| {
            let plain = self.from.scheme == "http://" && r.starts_with("http://");
            (plain || r.starts_with("https://")) && r.bytes().all(|b| b.is_ascii_graphic())
        });
        let realm = realm.ok_or_else(|| fault(format!("{} sends us to an odd place", self.from.host)))?;
        let to = self.work.join("ticket");
        // The registry knows best how it calls what we want.
        let own = || format!("repository:{}{}:pull", self.from.before, self.repository);
        let scope = format!("scope={}", word("scope").unwrap_or_else(own));
        let service = format!("service={}", word("service").unwrap_or_default());
        let path = to.to_string_lossy();
        let mut more = vec!["-G", "--data-urlencode", &scope, "-o", &*path];
        if word("service").is_some() {
            more.extend(["--data-urlencode", &service]);
        }
        let a = self.curl(&realm, &more)?;
        if a.why.is_some() {
            return Err(self.failed(a));
        }
        let b = fs::read(&to).map_err(at(&to))?;
        let _ = fs::remove_file(&to);
        let v: Value = serde_json::from_slice(&b).unwrap_or_default();
        let ticket = v["token"].as_str().or_else(|| v["access_token"].as_str()).unwrap_or_default();
        if ticket.is_empty() || !ticket.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(fault(format!("{} gives no ticket for {}", self.from.host, self.repository)));
        }
        // In a file, because everybody on this computer can read the words of a command.
        fs::write(self.login(), format!("Authorization: Bearer {ticket}\n")).map_err(at(&self.login()))
    }
    /// One part, checked. `size`: if somebody who counts has named it.
    fn part(&self, what: &str, digest: &str, size: Option<u64>) -> Result<PathBuf, Fault> {
        let want = hex(digest).ok_or_else(|| fault(format!("`{digest}` is no digest")))?;
        let to = self.work.join(want);
        if fs::read(&to).is_ok_and(|b| sum(&b) == want) {
            return Ok(to);
        }
        let part = self.work.join(format!("{want}.part"));
        let url = format!(
            "{}{}/v2/{}{}/{what}/{digest}",
            self.from.scheme, self.from.host, self.from.before, self.repository
        );
        let (most, path) = (size.unwrap_or(SMALL).to_string(), part.to_string_lossy().into_owned());
        let login = format!("@{}", self.login().display());
        let accept = format!("Accept: {KINDS}");
        let (mut signed_in, mut anew) = (false, false);
        loop {
            let has = fs::metadata(&part).map_or(0, |m| m.len());
            if size.is_none_or(|s| has >= s) {
                let _ = fs::remove_file(&part);
            }
            let begun = part.exists();
            let mut more = vec!["--max-filesize", &most, "-o", &path];
            if what == "manifests" {
                more.extend(["-H", &accept]);
            }
            if begun {
                more.extend(["-C", "-"]);
            }
            if self.login().exists() {
                more.extend(["-H", &login]);
            }
            let a = self.curl(&url, &more)?;
            // Tickets are good for some minutes only.
            if a.code == 401 && !signed_in {
                let _ = fs::remove_file(self.login());
                self.sign_in(a)?;
                signed_in = true;
                continue;
            }
            // It cannot go on in the middle.
            if begun && !anew && (a.code == 416 || a.end == 33) {
                let _ = fs::remove_file(&part);
                anew = true;
                continue;
            }
            if a.why.is_some() {
                return Err(self.failed(a));
            }
            let b = fs::read(&part).map_err(at(&part))?;
            if sum(&b) == want {
                fs::rename(&part, &to).map_err(at(&to))?;
                return Ok(to);
            }
            let _ = fs::remove_file(&part);
            // What was there before did not belong to it.
            if begun && !anew {
                anew = true;
                continue;
            }
            let text =
                format!("{} sent something else than the image that this release names", self.from.host);
            return Err(Fault::new("Download", text)
                .fix("something in between changes what comes. Try another network, or --registry"));
        }
    }
}

fn json(b: &[u8]) -> Result<Value, Fault> {
    serde_json::from_slice(b).map_err(|e| fault(format!("the image has a damaged manifest: {e}")))
}
/// Digest and size of the parts that a description names.
fn part_of(v: &Value) -> Option<(String, u64)> {
    let d = v["digest"].as_str().filter(|d| hex(d).is_some())?;
    Some((d.to_owned(), v["size"].as_u64()?))
}
/// The manifest for this kind of machine, if the image is for several.
fn for_kind(index: &Value, kind: &str) -> Result<Option<(String, u64)>, Fault> {
    let Some(all) = index["manifests"].as_array() else { return Ok(None) };
    let cpu = kind.strip_prefix("linux-").unwrap_or(kind);
    let fits = |m: &&Value| m["platform"]["os"] == "linux" && m["platform"]["architecture"] == cpu;
    let m = all.iter().find(fits).and_then(part_of);
    m.map(Some).ok_or_else(|| fault(format!("the image is not made for {kind}")))
}
/// The configuration and the layers.
fn content(manifest: &Value) -> Result<Vec<(String, u64)>, Fault> {
    let layers = manifest["layers"].as_array().filter(|l| !l.is_empty());
    let all =
        layers.map(|l| std::iter::once(&manifest["config"]).chain(l).map(part_of).collect::<Option<_>>());
    let all: Vec<(String, u64)> = all.flatten().ok_or_else(|| fault("the image has an odd manifest"))?;
    match all.iter().any(|p| p.1 > PART) {
        true => Err(fault(format!("the image has a part of more than {} MiB", PART >> 20))),
        false => Ok(all),
    }
}

/// Lays `image` for these kinds of machines into `folder`. What is there and good stays. After a failure the parts that
/// have come stay too, and the next try goes on with them.
pub fn fetch(
    image: &str,
    mirror: Option<&Registry>,
    kinds: &[String],
    folder: &Path,
    say: &mut dyn FnMut(String),
) -> Result<(), Fault> {
    let odd = || fault(format!("`{image}` is no name of an image with a digest"));
    let (host, repository, digest) = parts(image).ok_or_else(odd)?;
    let own = Registry::of(host);
    let work = folder.join("proxy.part");
    let talk = Talk { from: mirror.unwrap_or(&own), repository, work: &work };
    // From an earlier try, maybe at another registry.
    let _ = fs::remove_file(talk.login());
    for kind in kinds {
        let to = folder.join(proxy_file(kind));
        if to.is_file() && check(&to, image, kind).is_ok() {
            continue;
        }
        private(&work)?;
        say(format!("Asking {} for the image of the proxy, {kind}", talk.from.host));
        let read = |p: PathBuf| fs::read(&p).map_err(at(&p));
        let first = read(talk.part("manifests", digest, None)?)?;
        let mut all = vec![(digest.to_owned(), first.len() as u64)];
        let mut manifest = json(&first)?;
        if let Some((d, size)) = for_kind(&manifest, kind)? {
            manifest = json(&read(talk.part("manifests", &d, None)?)?)?;
            all.push((d, size));
        }
        let rest = content(&manifest)?;
        let size: u64 = rest.iter().map(|p| p.1).sum();
        say(format!("Downloading the image of the proxy ({} MB)", size.div_ceil(1_000_000)));
        for (d, size) in &rest {
            talk.part("blobs", d, Some(*size))?;
        }
        all.extend(rest);
        let new = to.with_extension("new");
        pack(&work, digest, &all, &new).map_err(at(&new))?;
        check(&new, image, kind)?;
        fs::rename(&new, &to).map_err(at(&to))?;
    }
    match fs::remove_dir_all(&work) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(at(&work)(e)),
        _ => Ok(()),
    }
}
/// From a mirror of releases, whose folders `release get` has made. The same file, checked in the same way.
pub fn from_mirror(from: &Where, v: Version, image: &str, kind: &str, folder: &Path) -> Result<(), Fault> {
    let (name, to) = (proxy_file(kind), folder.join(proxy_file(kind)));
    if to.is_file() && check(&to, image, kind).is_ok() {
        return Ok(());
    }
    let (url, new) = (from.file(v, &name), to.with_extension("new"));
    let most = (1u64 << 30).to_string();
    let got = run(curl(&url).args(["--max-filesize", &most, "-o"]).arg(&new).arg(&url), &url);
    match got.and_then(|_| check(&new, image, kind)) {
        Ok(()) => fs::rename(&new, &to).map_err(at(&to)),
        Err(e) => {
            let _ = fs::remove_file(&new);
            Err(e)
        }
    }
}
/// An OCI layout in one file, as `images.tar` of a release.
fn pack(work: &Path, digest: &str, all: &[(String, u64)], to: &Path) -> io::Result<()> {
    let mut t = tar::Builder::new(fs::File::create(to)?);
    let mut add = |name: &str, b: &[u8]| {
        let mut h = tar::Header::new_ustar();
        h.set_size(b.len() as u64);
        h.set_mode(0o644);
        t.append_data(&mut h, name, b)
    };
    let index = serde_json::json!({"schemaVersion": 2, "manifests": [{
        "mediaType": "application/vnd.oci.image.index.v1+json", "digest": digest, "size": all[0].1,
    }]});
    add("oci-layout", br#"{"imageLayoutVersion":"1.0.0"}"#)?;
    add("index.json", index.to_string().as_bytes())?;
    let mut done: Vec<&str> = vec![];
    for d in all.iter().filter_map(|(d, _)| hex(d)) {
        // A layer may stand there twice.
        if !done.contains(&d) {
            add(&format!("blobs/sha256/{d}"), &fs::read(work.join(d))?)?;
            done.push(d);
        }
    }
    t.into_inner()?.sync_all()
}
/// Whether all of `image` for this kind of machine lies in that file, unchanged.
pub fn check(file: &Path, image: &str, kind: &str) -> Result<(), Fault> {
    let bad = |w: &str| {
        fault(format!("{} is not the proxy of this release: {w}", file.display()))
            .fix("run `kermanich release get` again, or remove this file. Without it no Route works offline")
    };
    let digest = parts(image).ok_or_else(|| bad("the release names none"))?.2;
    let (mut good, mut small) = (vec![], BTreeMap::new());
    let mut t = tar::Archive::new(fs::File::open(file).map_err(at(file))?);
    let odd = |e: io::Error| bad(&e.to_string());
    for e in t.entries().map_err(odd)? {
        let mut e = e.map_err(odd)?;
        let name = e.path().map_err(odd)?.to_string_lossy().into_owned();
        let Some(want) = name.strip_prefix("blobs/sha256/") else { continue };
        let (mut h, mut b, mut buf) = (Sha256::new(), vec![], vec![0; 1 << 16]);
        loop {
            let n = e.read(&mut buf).map_err(odd)?;
            if n == 0 {
                break;
            }
            h.update(&buf[..n]);
            if (b.len() + n) as u64 <= SMALL {
                b.extend(&buf[..n]);
            }
        }
        let is: String = h.finalize().iter().map(|b| format!("{b:02x}")).collect();
        if is != want {
            return Err(bad(&format!("{want} in it was changed")));
        }
        small.insert(format!("sha256:{want}"), b);
        good.push(format!("sha256:{want}"));
    }
    let read = |d: &str| small.get(d).ok_or_else(|| bad(&format!("{d} is not in it"))).and_then(|b| json(b));
    let mut manifest = read(digest)?;
    if let Some((d, _)) = for_kind(&manifest, kind)? {
        manifest = read(&d)?;
    }
    match content(&manifest)?.into_iter().find(|p| !good.contains(&p.0)) {
        Some((d, _)) => Err(bad(&format!("{d} is not in it"))),
        None => Ok(()),
    }
}
