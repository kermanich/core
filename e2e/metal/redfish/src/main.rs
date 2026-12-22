//! A management controller for tests: the small part of Redfish that kermanich uses, over TLS with a
//! certificate of its own, in front of commands that switch a virtual machine.
//!
//!   kerm-redfish <folder>
//!
//! The folder holds `machines.json`:
//!   {"listen": "10.0.0.1:8443",
//!    "systems": {"m2": {"uuid": "…", "state": "<command that prints On or Off>", "off": "…", "on": "…"}}}
//! The server writes `certificate` (its SHA-256) and `login` (name and password, a line each,
//! only for the owner) into it. The file `mode`
//! makes it misbehave: `liar` says Off and switches nothing, `deaf` takes orders and does nothing, `silent`
//! does not answer.
use base64::{Engine, prelude::BASE64_STANDARD};
use http_body_util::{BodyExt, Full, Limited};
use hyper::{
    Method, Request, Response,
    body::{Bytes, Incoming},
    header::AUTHORIZATION,
    service::service_fn,
};
use hyper_util::rt::TokioIo;
use ring::rand::{SecureRandom, SystemRandom};
use rustls::{ServerConfig, pki_types::PrivateKeyDer};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    convert::Infallible,
    error::Error,
    fs,
    io::Write,
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{net::TcpListener, process::Command, time::timeout};

#[derive(Deserialize)]
struct Settings {
    listen: String,
    systems: BTreeMap<String, System>,
}
#[derive(Deserialize)]
struct System {
    #[serde(default)]
    uuid: String,
    state: String,
    off: String,
    on: String,
}
struct Server {
    folder: PathBuf,
    systems: BTreeMap<String, System>,
    /// The whole `authorization` header.
    login: String,
    /// What `liar` has switched off, as far as it says.
    lies: Mutex<BTreeMap<String, bool>>,
}
type Out = Result<(u16, Value), String>;

fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}
/// Only the owner can read it.
fn private(p: &Path, text: &str) -> std::io::Result<()> {
    let _ = fs::remove_file(p);
    fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(p)?.write_all(text.as_bytes())
}
async fn run(line: &str) -> Result<String, String> {
    let c = Command::new("sh").args(["-c", line]).stdin(Stdio::null()).kill_on_drop(true).output();
    let o = timeout(Duration::from_secs(300), c).await.map_err(|_| "the command did not end")?;
    let o = o.map_err(|e| e.to_string())?;
    match o.status.success() {
        true => Ok(String::from_utf8_lossy(&o.stdout).trim().to_owned()),
        false => Err(String::from_utf8_lossy(&o.stderr).trim().to_owned()),
    }
}
impl Server {
    fn mode(&self) -> String {
        fs::read_to_string(self.folder.join("mode")).unwrap_or_default().trim().to_owned()
    }
    async fn answer(&self, method: &Method, path: &str, body: &[u8]) -> Out {
        const ALL: &str = "/redfish/v1/Systems";
        const RESET: &str = "/Actions/ComputerSystem.Reset";
        let no = |n: u16, what: &str| {
            Ok((n, json!({"error": {"code": "Base.1.8.GeneralError", "message": what}})))
        };
        if (method, path) == (&Method::GET, ALL) {
            let all: Vec<Value> =
                self.systems.keys().map(|n| json!({"@odata.id": format!("{ALL}/{n}")})).collect();
            return Ok((200, json!({"@odata.id": ALL, "Members@odata.count": all.len(), "Members": all})));
        }
        let Some(rest) = path.strip_prefix(ALL).and_then(|p| p.strip_prefix('/')) else {
            return no(404, "no such resource");
        };
        let (name, reset) = rest.strip_suffix(RESET).map_or((rest, false), |n| (n, true));
        let Some(s) = self.systems.get(name) else { return no(404, "no such system") };
        let mode = self.mode();
        if !reset {
            if method != Method::GET {
                return no(405, "only GET");
            }
            let lie = self.lies.lock().unwrap().get(name).is_some_and(|off| *off) && mode == "liar";
            let power = if lie { "Off".into() } else { run(&s.state).await? };
            return Ok((
                200,
                json!({
                    "@odata.id": path, "Id": name, "Name": name, "UUID": s.uuid, "PowerState": power,
                    "Actions": {"#ComputerSystem.Reset": {
                        "target": format!("{path}{RESET}"),
                        "ResetType@Redfish.AllowableValues": ["On", "ForceOff"]
                    }}
                }),
            ));
        }
        if method != Method::POST {
            return no(405, "only POST");
        }
        let what = serde_json::from_slice::<Value>(body).unwrap_or_default()["ResetType"].clone();
        let line = match what.as_str() {
            Some("ForceOff") => &s.off,
            Some("On") => &s.on,
            _ => return no(400, "ResetType is not one of the allowed values"),
        };
        println!("{name}: {what} ({})", if mode.is_empty() { "honest" } else { &mode });
        match mode.as_str() {
            "liar" => drop(self.lies.lock().unwrap().insert(name.into(), what == "ForceOff")),
            "deaf" => {}
            // Like a real one, it does not wait until the machine has started.
            _ => {
                let (name, line) = (name.to_owned(), line.clone());
                tokio::spawn(async move {
                    if let Err(e) = run(&line).await {
                        println!("{name}: {e}");
                    }
                });
            }
        }
        Ok((204, Value::Null))
    }
    async fn serve(self: Arc<Self>, q: Request<Incoming>) -> Result<Response<Full<Bytes>>, Infallible> {
        if self.mode() == "silent" {
            std::future::pending::<()>().await;
        }
        let (head, body) = q.into_parts();
        let given = head.headers.get(AUTHORIZATION).and_then(|h| h.to_str().ok()).unwrap_or_default();
        let (code, j) = if given != self.login {
            (401, json!({"error": {"code": "Base.1.8.NoValidSession", "message": "who are you?"}}))
        } else {
            let body = Limited::new(body, 4096).collect().await.map(|b| b.to_bytes()).unwrap_or_default();
            self.answer(&head.method, head.uri.path(), &body).await.unwrap_or_else(|e| {
                println!("{} {}: {e}", head.method, head.uri.path());
                (500, json!({"error": {"code": "Base.1.8.InternalError", "message": e}}))
            })
        };
        let body = if j.is_null() { Bytes::new() } else { j.to_string().into() };
        let r = Response::builder().status(code).header("content-type", "application/json");
        Ok(r.header("odata-version", "4.0").body(Full::new(body)).unwrap())
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let folder: PathBuf =
        std::env::args_os().nth(1).ok_or("usage: kerm-redfish <folder with machines.json>")?.into();
    let s: Settings = serde_json::from_slice(&fs::read(folder.join("machines.json"))?)?;
    let key = rcgen::KeyPair::generate()?;
    // The name is wrong on purpose, as in many real ones: only the fingerprint counts.
    let cert = rcgen::CertificateParams::new(vec!["bmc.invalid".into()])?.self_signed(&key)?;
    let mut b = [0; 18];
    SystemRandom::new().fill(&mut b).map_err(|_| "no random numbers")?;
    let password = BASE64_STANDARD.encode(b);
    let login = format!("Basic {}", BASE64_STANDARD.encode(format!("root:{password}")));
    private(&folder.join("login"), &format!("root\n{password}\n"))?;
    let print = ring::digest::digest(&ring::digest::SHA256, cert.der());
    fs::write(folder.join("certificate"), hex(print.as_ref()))?;
    let key = PrivateKeyDer::Pkcs8(key.serialize_der().into());
    #[allow(deprecated)]
    let provider = rustls::crypto::ring::default_provider();
    let tls = ServerConfig::builder_with_provider(Arc::new(provider))
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(vec![cert.der().clone()], key)?;
    let tls = tokio_rustls::TlsAcceptor::from(Arc::new(tls));
    let door = TcpListener::bind(&s.listen).await?;
    println!("{} systems at https://{}", s.systems.len(), s.listen);
    let server = Arc::new(Server { folder, systems: s.systems, login, lies: Mutex::default() });
    loop {
        let Ok((c, _)) = door.accept().await else { continue };
        let (tls, server) = (tls.clone(), server.clone());
        tokio::spawn(async move {
            let Ok(Ok(c)) = timeout(Duration::from_secs(10), tls.accept(c)).await else { return };
            let answer = service_fn(move |q| server.clone().serve(q));
            let _ =
                hyper::server::conn::http1::Builder::new().serve_connection(TokioIo::new(c), answer).await;
        });
    }
}
