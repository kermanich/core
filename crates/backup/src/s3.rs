//! The few calls of the S3 protocol that backups need, for AWS and for everything that speaks it.
//! Every request may be repeated: names are never used twice, and parts count by number.
use crate::{Credentials, Keys, bad};
use http_body_util::{BodyExt, Full, Limited};
use hyper::{Request, body::Bytes, client::conn::http1, header::HeaderValue};
use hyper_util::rt::TokioIo;
use kermanich_gate::{self as gate, Said, Sender};
use kermanich_proto::{
    Fault,
    backup::{Ask, File, Kind, Signed},
};
use ring::{digest, hmac};
use std::{
    sync::Arc,
    time::{Duration, SystemTime},
};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::TcpStream,
    time::timeout,
};
use zeroize::Zeroizing;

/// One request carries at most this much. S3 wants at least 5 MiB, and takes 10,000 of them.
const PART: usize = 32 << 20;
const ANSWER: Duration = Duration::from_secs(120);
const TRIES: u32 = 5;

#[derive(Clone)]
pub struct S3 {
    pub bucket: String,
    pub region: String,
    /// `https://host[:port]`. `http` only for an address of this machine.
    pub endpoint: Option<String>,
    /// The only authority for its certificate, in PEM. `None`: those that this machine trusts.
    pub ca: Option<String>,
    pub credentials: Credentials,
}
pub(crate) struct Answer {
    pub(crate) status: u16,
    pub(crate) etag: String,
    pub(crate) length: Option<u64>,
    pub(crate) body: Bytes,
}
enum Trouble {
    /// Another try may work.
    Again(String),
    No(Fault),
}

fn fault_of(t: Trouble) -> Fault {
    match t {
        Trouble::Again(why) => bad(why),
        Trouble::No(f) => f,
    }
}
fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}
fn sha256(b: &[u8]) -> String {
    hex(digest::digest(&digest::SHA256, b).as_ref())
}
fn mac(key: &[u8], text: &str) -> hmac::Tag {
    hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, key), text.as_bytes())
}
fn encode(s: &str, keep_slash: bool) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => out.push(b as char),
            b'/' if keep_slash => out.push('/'),
            _ => out += &format!("%{b:02X}"),
        }
    }
    out
}
/// AWS Signature Version 4 (IAM user guide, "Create a signed AWS API request"). Every header is signed.
fn sign(
    [method, path, query]: [&str; 3],
    headers: &mut Vec<(String, String)>,
    hash: &str,
    keys: &Keys,
    region: &str,
    time: &str,
) {
    headers.push(("x-amz-date".into(), time.into()));
    headers.push(("x-amz-content-sha256".into(), hash.into()));
    if !keys.session.is_empty() {
        headers.push(("x-amz-security-token".into(), keys.session.clone()));
    }
    headers.sort();
    let names = headers.iter().map(|h| h.0.as_str()).collect::<Vec<_>>().join(";");
    let lines: String = headers.iter().map(|(k, v)| format!("{k}:{}\n", v.trim())).collect();
    let whole = format!("{method}\n{path}\n{query}\n{lines}\n{names}\n{hash}");
    let scope = format!("{}/{region}/s3/aws4_request", &time[..8]);
    let text = format!("AWS4-HMAC-SHA256\n{time}\n{scope}\n{}", sha256(whole.as_bytes()));
    let first = Zeroizing::new(format!("AWS4{}", *keys.secret));
    let mut key = mac(first.as_bytes(), &time[..8]);
    for step in [region, "s3", "aws4_request"] {
        key = mac(key.as_ref(), step);
    }
    let signature = hex(mac(key.as_ref(), &text).as_ref());
    let id = &keys.id;
    headers.push((
        "authorization".into(),
        format!("AWS4-HMAC-SHA256 Credential={id}/{scope}, SignedHeaders={names}, Signature={signature}"),
    ));
}

/// The text of every `<name>`. Enough for answers whose content we wrote ourselves.
pub(crate) fn tags<'a>(xml: &'a str, name: &str) -> impl Iterator<Item = &'a str> + use<'a> {
    let (open, close) = (format!("<{name}>"), format!("</{name}>"));
    let mut rest = xml;
    std::iter::from_fn(move || {
        let from = rest.find(&open)? + open.len();
        let to = from + rest[from..].find(&close)?;
        let found = &rest[from..to];
        rest = &rest[to + close.len()..];
        Some(found)
    })
}

impl S3 {
    /// Host, whether with TLS, and the start of every path.
    fn place(&self) -> Result<(String, bool, String), Fault> {
        let Some(e) = &self.endpoint else {
            // A dot in the name does not fit the certificate of `<bucket>.s3…`.
            return Ok(match self.bucket.contains('.') {
                true => (format!("s3.{}.amazonaws.com", self.region), true, format!("/{}", self.bucket)),
                false => (format!("{}.s3.{}.amazonaws.com", self.bucket, self.region), true, String::new()),
            });
        };
        let e = e.trim_end_matches('/');
        let path = format!("/{}", self.bucket);
        if let Some(host) = e.strip_prefix("https://").filter(|h| !h.is_empty() && !h.contains('/')) {
            return Ok((host.into(), true, path));
        }
        let local = |h: &str| h.parse::<std::net::SocketAddr>().is_ok_and(|a| a.ip().is_loopback());
        match e.strip_prefix("http://").filter(|h| local(h)) {
            Some(host) => Ok((host.into(), false, path)),
            None => Err(bad(format!("`{e}` cannot be used: write https://<host>"))),
        }
    }
    /// Only to refuse a wrong address early.
    pub fn check(&self) -> Result<(), Fault> {
        self.place().map(|_| ())
    }
    async fn once(
        &self,
        method: &str,
        key: &str,
        query: &[(&str, &str)],
        more: &[(&str, String)],
        body: Bytes,
    ) -> Result<Answer, Trouble> {
        let q = self.signed([method, key], query, more, &sha256(&body)).await?;
        send(&q, body).await
    }
    /// `hash` is the SHA-256 of the content. S3 refuses any other content under this signature.
    async fn signed(
        &self,
        [method, key]: [&str; 2],
        query: &[(&str, &str)],
        more: &[(&str, String)],
        hash: &str,
    ) -> Result<Signed, Trouble> {
        let (host, tls, base) = self.place().map_err(Trouble::No)?;
        let keys = keys(&self.credentials).await?;
        let path = match (base.as_str(), key) {
            ("", "") => "/".to_owned(),
            (b, "") => b.to_owned(),
            (b, k) => format!("{b}/{}", encode(k, true)),
        };
        let mut query: Vec<String> =
            query.iter().map(|(k, v)| format!("{}={}", encode(k, false), encode(v, false))).collect();
        query.sort();
        let query = query.join("&");
        let mut headers = vec![("host".to_owned(), host.clone())];
        headers.extend(more.iter().map(|(k, v)| ((*k).to_owned(), v.clone())));
        let now = jiff::Timestamp::try_from(SystemTime::now()).unwrap_or(jiff::Timestamp::UNIX_EPOCH);
        let time = now.strftime("%Y%m%dT%H%M%SZ").to_string();
        sign([method, &path, &query], &mut headers, hash, &keys, &self.region, &time);
        let target = if query.is_empty() { path } else { format!("{path}?{query}") };
        Ok(Signed { method: method.into(), host, tls, target, headers, ca: self.ca.clone() })
    }
    /// One request about one file below `at`, for somebody who has no login. Whether they may do that was decided
    /// before. It is good for 15 minutes: S3 refuses an older date.
    pub async fn sign_for(&self, at: &str, ask: &Ask) -> Result<Signed, Fault> {
        let file = |f: &File| format!("{at}{}", f.path());
        let r = match ask {
            Ask::List { kind, after } => {
                let folder = format!("{at}{}/", kind.folder());
                let after = after.clone().map(|name| file(&File { kind: *kind, name }));
                let mut q = vec![("list-type", "2"), ("prefix", folder.as_str())];
                q.extend(after.as_deref().map(|a| ("start-after", a)));
                self.signed(["GET", ""], &q, &[], &sha256(b"")).await
            }
            Ask::Size(f) => self.signed(["HEAD", &file(f)], &[], &[], &sha256(b"")).await,
            Ask::Read { file: f, from, to } => {
                let to = to.map(|t| t.saturating_sub(1).to_string()).unwrap_or_default();
                let range = [("range", format!("bytes={from}-{to}"))];
                self.signed(["GET", &file(f)], &[], &range, &sha256(b"")).await
            }
            Ask::Write { file: f, sha256 } => {
                // The one file whose name does not say what is in it.
                let once = [("if-none-match", "*".to_owned())];
                let more = if f.kind == Kind::Config { &once[..] } else { &[] };
                self.signed(["PUT", &file(f)], &[], more, sha256).await
            }
            Ask::Remove(f) => self.signed(["DELETE", &file(f)], &[], &[], &sha256(b"")).await,
        };
        r.map_err(fault_of)
    }
    /// Until there is an answer that another try would not change.
    pub(crate) async fn call(
        &self,
        method: &str,
        key: &str,
        query: &[(&str, &str)],
        more: &[(&str, String)],
        body: Bytes,
    ) -> Result<Answer, Fault> {
        let mut why = String::new();
        for n in 0..TRIES {
            if n > 0 {
                tokio::time::sleep(Duration::from_millis(500 << n)).await;
            }
            match self.once(method, key, query, more, body.clone()).await {
                Ok(a) if a.status >= 500 || a.status == 429 || a.status == 408 => {
                    why = format!("it answered with {}", said(&a));
                }
                Ok(a) => return Ok(a),
                Err(Trouble::Again(e)) => why = e,
                Err(Trouble::No(f)) => return Err(f),
            }
        }
        let f = bad(format!("the bucket {} cannot be reached: {why}", self.bucket));
        Err(match () {
            () if why.contains("CaUsedAsEndEntity") => f.fix(
                "its certificate is an authority itself, as `openssl req -x509` makes it. Make one for the server that \
                 this authority signs",
            ),
            () if why.contains("UnknownIssuer") => f.fix("name the authority that signed its certificate: --ca <file>"),
            () => f,
        })
    }
    pub(crate) fn refused(&self, doing: &str, a: &Answer) -> Fault {
        let f = bad(format!("the bucket {} refuses {doing}: {}", self.bucket, said(a)));
        match a.status {
            403 => f.fix("look at the rights: s3:PutObject, s3:GetObject, s3:ListBucket, s3:DeleteObject"),
            301 | 307 | 400 => f.fix("look at `region`"),
            404 => f.fix("look at the name of the bucket. kermanich does not make it"),
            _ => f,
        }
    }

    /// `read` gives the content from a place on, exactly as much as it is asked for.
    pub async fn put(
        &self,
        key: &str,
        size: u64,
        mut read: impl FnMut(u64, usize) -> std::io::Result<Vec<u8>>,
    ) -> Result<(), Fault> {
        let mut part = |at: u64| {
            let want = (size - at).min(PART as u64) as usize;
            let b = read(at, want).map_err(|e| bad(format!("the finished backup cannot be read: {e}")));
            b.map(Bytes::from)
        };
        if size <= PART as u64 {
            let a = self.call("PUT", key, &[], &[], part(0)?).await?;
            return if a.status == 200 { Ok(()) } else { Err(self.refused("the backup", &a)) };
        }
        let a = self.call("POST", key, &[("uploads", "")], &[], Bytes::new()).await?;
        let text = String::from_utf8_lossy(&a.body).into_owned();
        let id = tags(&text, "UploadId").next().filter(|_| a.status == 200);
        let id = id.ok_or_else(|| self.refused("a large backup", &a))?;
        let work = async {
            let mut list = String::new();
            for n in 1..=size.div_ceil(PART as u64) {
                let body = part((n - 1) * PART as u64)?;
                let number = n.to_string();
                let q = [("partNumber", number.as_str()), ("uploadId", id)];
                let a = self.call("PUT", key, &q, &[], body).await?;
                if a.status != 200 || a.etag.is_empty() {
                    return Err(self.refused(&format!("part {n} of the backup"), &a));
                }
                list += &format!("<Part><PartNumber>{n}</PartNumber><ETag>{}</ETag></Part>", a.etag);
            }
            let body = format!("<CompleteMultipartUpload>{list}</CompleteMultipartUpload>");
            let a = self.call("POST", key, &[("uploadId", id)], &[], body.into()).await?;
            // This one call may fail with the status 200.
            let failed = String::from_utf8_lossy(&a.body).contains("<Error>");
            if a.status != 200 || failed { Err(self.refused("the end of the backup", &a)) } else { Ok(()) }
        };
        let r = work.await;
        if r.is_err() {
            // Parts without an end cost money and are in no list.
            let _ = self.call("DELETE", key, &[("uploadId", id)], &[], Bytes::new()).await;
        }
        r
    }
    pub async fn get(
        &self,
        key: &str,
        size: u64,
        mut write: impl FnMut(&[u8]) -> std::io::Result<()>,
    ) -> Result<(), Fault> {
        let mut at = 0;
        while at < size {
            let to = (at + PART as u64).min(size);
            let range = [("range", format!("bytes={at}-{}", to - 1))];
            let a = self.call("GET", key, &[], &range, Bytes::new()).await?;
            if !matches!(a.status, 200 | 206) {
                return Err(self.refused("reading the backup", &a));
            }
            if a.body.len() as u64 != to - at {
                return Err(bad("the bucket gave another length than its list"));
            }
            write(&a.body).map_err(|e| bad(format!("the backup cannot be stored here: {e}")))?;
            at = to;
        }
        Ok(())
    }
    pub async fn list(&self, prefix: &str) -> Result<Vec<(String, u64)>, Fault> {
        let mut all = vec![];
        let mut token: Option<String> = None;
        loop {
            let mut q = vec![("list-type", "2"), ("prefix", prefix)];
            q.extend(token.as_deref().map(|t| ("continuation-token", t)));
            let a = self.call("GET", "", &q, &[], Bytes::new()).await?;
            if a.status != 200 {
                return Err(self.refused("its list", &a));
            }
            let text = String::from_utf8_lossy(&a.body).into_owned();
            for c in tags(&text, "Contents") {
                let size = tags(c, "Size").next().and_then(|s| s.parse().ok());
                let (Some(k), Some(size)) = (tags(c, "Key").next(), size) else {
                    return Err(bad("the list of the bucket cannot be understood"));
                };
                all.push((k.to_owned(), size));
            }
            let more = tags(&text, "IsTruncated").next() == Some("true");
            let next = tags(&text, "NextContinuationToken").next().map(|t| t.replace("&amp;", "&"));
            match (more, next) {
                (false, _) => return Ok(all),
                // Without this an unfinished list would look like a complete one.
                (true, None) => return Err(bad("the list of the bucket breaks off")),
                (true, t) => token = t,
            }
        }
    }
    pub async fn remove(&self, key: &str) -> Result<(), Fault> {
        let a = self.call("DELETE", key, &[], &[], Bytes::new()).await?;
        if matches!(a.status, 200 | 204 | 404) { Ok(()) } else { Err(self.refused("a delete", &a)) }
    }
}
/// Without another try, and without looking at the answer.
async fn send(s: &Signed, body: Bytes) -> Result<Answer, Trouble> {
    let mut q = Request::builder().method(s.method.as_str()).uri(&s.target);
    for (k, v) in &s.headers {
        let mut v = HeaderValue::from_str(v)
            .map_err(|_| Trouble::No(bad("the credentials have characters that do not belong there")))?;
        v.set_sensitive(k == "authorization" || k == "x-amz-security-token");
        q = q.header(k, v);
    }
    let q = q.body(Full::new(body)).map_err(|e| Trouble::No(bad(e.to_string())))?;
    let host = &s.host;
    let again = |e: &dyn std::fmt::Display| Trouble::Again(format!("{host}: {e}"));
    let (name, port) = match host.rsplit_once(':') {
        Some((n, p)) if p.parse::<u16>().is_ok() => (n.to_owned(), host.clone()),
        _ => (host.clone(), format!("{host}:443")),
    };
    let tcp = timeout(Duration::from_secs(10), TcpStream::connect(&port)).await;
    let tcp = tcp.map_err(|_| again(&"no connection within 10 s"))?.map_err(|e| again(&e))?;
    if !s.tls {
        return exchange(tcp, q).await.map_err(|e| again(&e));
    }
    let name = rustls::pki_types::ServerName::try_from(name).map_err(|e| Trouble::No(bad(e.to_string())))?;
    let tls =
        timeout(Duration::from_secs(10), connector(s.ca.as_deref()).map_err(Trouble::No)?.connect(name, tcp))
            .await;
    let tls = tls.map_err(|_| again(&"no TLS within 10 s"))?.map_err(|e| again(&e))?;
    exchange(tls, q).await.map_err(|e| again(&e))
}
/// For the member that leads: it has the login, so nobody else has to sign. Volumes are at `at`.
#[derive(Clone)]
pub struct Direct {
    pub s3: S3,
    pub at: String,
}
impl Direct {
    /// For somebody else, who may do this and has no login.
    pub async fn signed(&self, ask: &Ask) -> Result<Signed, Fault> {
        self.s3.sign_for(&self.at, ask).await
    }
}
impl Sender for Direct {
    fn sign(&self, ask: Ask) -> Said<'_, Signed> {
        Box::pin(async move { self.signed(&ask).await.map_err(|f| gate::Trouble::Away(f.text)) })
    }
    fn send(&self, q: Signed, body: Bytes) -> Said<'_, gate::Answer> {
        Box::pin(async move {
            match send(&q, body).await {
                Ok(a) => Ok(gate::Answer { status: a.status, length: a.length, body: a.body }),
                Err(Trouble::Again(why)) => Err(gate::Trouble::Away(why)),
                Err(Trouble::No(f)) => Err(gate::Trouble::No(f.text)),
            }
        })
    }
}
fn said(a: &Answer) -> String {
    let text = String::from_utf8_lossy(&a.body).into_owned();
    let word = |t| {
        let w = tags(&text, t).next().unwrap_or("");
        w.chars().filter(|c| !c.is_control()).take(200).collect::<String>()
    };
    format!("{} {} {}", a.status, word("Code"), word("Message")).trim().to_owned()
}
/// `text` has at least one certificate, and all in it can be used.
pub fn authority(text: &str) -> Result<rustls::RootCertStore, Fault> {
    use rustls::pki_types::{CertificateDer, pem::PemObject as _};
    let mut roots = rustls::RootCertStore::empty();
    for c in CertificateDer::pem_slice_iter(text.as_bytes()) {
        let c = c.map_err(|e| bad(format!("the authority of the place: {e}")))?;
        roots.add(c).map_err(|e| bad(format!("the authority of the place: {e}")))?;
    }
    if roots.is_empty() { Err(bad("the authority of the place has no certificate in it")) } else { Ok(roots) }
}
fn connector(ca: Option<&str>) -> Result<tokio_rustls::TlsConnector, Fault> {
    let mut roots = rustls::RootCertStore::empty();
    match ca {
        Some(t) => roots = authority(t)?,
        None => _ = roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs),
    }
    if roots.is_empty() {
        return Err(bad("this machine has no list of trusted authorities").fix("apt install ca-certificates"));
    }
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let tls = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| bad(e.to_string()))?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(Arc::new(tls).into())
}
async fn exchange<S>(s: S, q: Request<Full<Bytes>>) -> Result<Answer, String>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let work = async {
        let (mut send, connection) = http1::handshake(TokioIo::new(s)).await.map_err(|e| e.to_string())?;
        let connection = tokio::spawn(connection);
        let a = send.send_request(q).await.map_err(|e| e.to_string())?;
        let status = a.status().as_u16();
        let etag = a.headers().get("etag").and_then(|v| v.to_str().ok()).unwrap_or("").to_owned();
        let length = a.headers().get("content-length").and_then(|v| v.to_str().ok()?.parse().ok());
        let body =
            Limited::new(a.into_body(), PART + (1 << 20)).collect().await.map_err(|e| e.to_string())?;
        connection.abort();
        Ok(Answer { status, etag, length, body: body.to_bytes() })
    };
    timeout(ANSWER, work).await.map_err(|_| "no answer within two minutes".to_owned())?
}

/// Address of the service that tells a machine in AWS who it is.
const MACHINE: &str = "169.254.169.254:80";
const ROLES: &str = "/latest/meta-data/iam/security-credentials/";
pub(crate) async fn login(c: &Credentials) -> Result<Keys, Fault> {
    keys(c).await.map_err(fault_of)
}
async fn keys(c: &Credentials) -> Result<Keys, Trouble> {
    match c {
        Credentials::File(p) => {
            let at = |e: &dyn std::fmt::Display| Trouble::No(bad(format!("{}: {e}", p.display())));
            let t = Zeroizing::new(std::fs::read_to_string(p).map_err(|e| at(&e))?);
            let get = |k: &str| {
                t.lines()
                    .filter_map(|l| l.split_once('='))
                    .find(|(x, _)| x.trim().eq_ignore_ascii_case(k))
                    .map(|(_, v)| v.trim().to_owned())
            };
            let (id, secret) = (get("aws_access_key_id"), get("aws_secret_access_key").map(Zeroizing::new));
            match (id, secret) {
                (Some(id), Some(secret)) if !id.is_empty() && !secret.is_empty() => {
                    Ok(Keys { id, secret, session: get("aws_session_token").unwrap_or_default() })
                }
                _ => Err(at(&"it needs the lines `aws_access_key_id = …` and `aws_secret_access_key = …`")),
            }
        }
        Credentials::Machine => machine().await,
        Credentials::Given(k) => Ok(k.clone()),
    }
}
async fn machine() -> Result<Keys, Trouble> {
    let again = |e: String| Trouble::Again(format!("the role of this machine: {e}"));
    let ask = async |method: &str, path: &str, header: (&str, &str)| {
        let tcp = timeout(Duration::from_secs(3), TcpStream::connect(MACHINE)).await;
        let tcp = tcp.map_err(|_| again("no answer. Is this a machine in AWS?".into()))?;
        let q = Request::builder()
            .method(method)
            .uri(path)
            .header("host", "169.254.169.254")
            .header(header.0, header.1)
            .body(Full::new(Bytes::new()))
            .map_err(|e| again(e.to_string()))?;
        let a = exchange(tcp.map_err(|e| again(e.to_string()))?, q).await.map_err(again)?;
        match a.status {
            200 => Ok(Zeroizing::new(String::from_utf8_lossy(&a.body).into_owned())),
            404 => Err(Trouble::No(bad("this machine has no role in AWS").fix("attach an instance profile"))),
            s => Err(again(format!("status {s}"))),
        }
    };
    let token = ask("PUT", "/latest/api/token", ("x-aws-ec2-metadata-token-ttl-seconds", "300")).await?;
    let with = ("x-aws-ec2-metadata-token", token.trim());
    let role = ask("GET", ROLES, with).await?;
    let role = encode(role.lines().next().unwrap_or("").trim(), false);
    let j = ask("GET", &format!("{ROLES}{role}"), with).await?;
    let j: serde_json::Value =
        serde_json::from_str(&j).map_err(|_| again("an answer that cannot be read".into()))?;
    let get = |k: &str| j[k].as_str().unwrap_or("").to_owned();
    let secret = Zeroizing::new(get("SecretAccessKey"));
    let k = Keys { id: get("AccessKeyId"), secret, session: get("Token") };
    if k.id.is_empty() { Err(again("no keys in the answer".into())) } else { Ok(k) }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// The signature that botocore 1.x makes of the same request, with a made-up key.
    #[test]
    fn signs_as_botocore_does() {
        let keys = Keys {
            id: "made-up".into(),
            secret: Zeroizing::new("not-a-real-one".into()),
            session: String::new(),
        };
        let mut h = vec![
            ("host".to_owned(), "bucket.s3.eu-central-1.amazonaws.com".to_owned()),
            ("range".to_owned(), "bytes=0-9".to_owned()),
        ];
        let what = ["GET", "/a%20b/c", "list-type=2&prefix=x%2Fy"];
        sign(what, &mut h, &sha256(b""), &keys, "eu-central-1", "20261220T100000Z");
        let a = &h.last().unwrap().1;
        assert!(
            a.ends_with("Signature=fdbaada217e0d741136cdae9dbc844657684687ae80ce44c33f9362f49668f7c"),
            "{a}"
        );
    }
    #[test]
    fn where_requests_go() {
        let at = |bucket: &str, endpoint: Option<&str>| {
            let (bucket, endpoint) = (bucket.into(), endpoint.map(Into::into));
            S3 {
                bucket,
                region: "eu-central-1".into(),
                endpoint,
                ca: None,
                credentials: Credentials::Machine,
            }
            .place()
        };
        assert_eq!(at("b", None).unwrap(), ("b.s3.eu-central-1.amazonaws.com".into(), true, String::new()));
        assert_eq!(at("a.b", None).unwrap(), ("s3.eu-central-1.amazonaws.com".into(), true, "/a.b".into()));
        assert_eq!(at("b", Some("https://s3.example:9000/")).unwrap().0, "s3.example:9000");
        assert!(at("b", Some("http://127.0.0.1:9000")).is_ok());
        for no in ["http://s3.example", "http://127.0.0.1.example:80", "s3.example", "https://"] {
            assert!(at("b", Some(no)).is_err(), "{no}");
        }
    }
    #[test]
    fn an_authority_that_says_nothing_is_not_everybody() {
        for no in ["", "x", "-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n"] {
            assert!(authority(no).is_err() && connector(Some(no)).is_err(), "{no}");
        }
    }
    #[test]
    fn reads_lists() {
        let x = "<A><Key>a/b</Key><Size>3</Size></A><A><Key>c</Key></A><Key>cut";
        assert_eq!(tags(x, "Key").collect::<Vec<_>>(), ["a/b", "c"]);
    }
}
