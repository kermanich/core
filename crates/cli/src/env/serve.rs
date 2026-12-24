//! `kermanich env serve`: environments for one test process. Each line in is a question as JSON, and each line out the
//! answer to one of them. So a library in any language needs no TLS, no sign-in and nothing that repeats.
//!
//! The pipe is the claim: when the test process dies, however that happens, its end closes, and everything is given
//! back. What the lines look like: `docs/reference/env-serve.md`.
use super::{
    for_wait,
    run::{Signals, give, keeps, lease_ms},
    secret, take, taken, until_ready,
};
use crate::{Out, connect, logs, patch, usage};
use kermanich_model::Value;
use kermanich_proto::{
    Fault,
    env::{EnvRequest, EnvView},
};
use serde::Deserialize;
use serde_json::{Map, Value as Json, json};
use std::{
    collections::BTreeMap,
    io::{BufRead, Write},
    net::SocketAddr,
    sync::{Arc, Mutex},
};
use tokio::{signal::unix::SignalKind, sync::mpsc, task::JoinSet};

/// What the lines mean. A library asks for it first, and says so when it needs another one.
const PROTOCOL: u32 = 1;

#[derive(Deserialize)]
struct Asked {
    id: u64,
    #[serde(flatten)]
    call: Call,
}
#[derive(Deserialize)]
#[serde(tag = "call", rename_all = "camelCase")]
enum Call {
    Hello,
    Take {
        pool: String,
        namespace: Option<String>,
        wait: Option<String>,
    },
    /// Paths with their new values. `null` takes a field away.
    Patch {
        env: String,
        object: String,
        set: Map<String, Json>,
        wait: Option<String>,
    },
    Address {
        env: String,
        object: String,
        port: Option<u16>,
    },
    Secret {
        env: String,
        object: String,
        key: String,
    },
    Logs {
        env: String,
        object: String,
        lines: Option<u32>,
    },
    Reset {
        env: String,
        wait: Option<String>,
    },
    Give {
        env: String,
    },
}

/// One environment that the test process has.
struct Has {
    view: EnvView,
    /// Says again and again that we are here, and leads the ports there.
    tasks: JoinSet<()>,
    ports: BTreeMap<(String, Option<u16>), SocketAddr>,
}
type All = Arc<Mutex<BTreeMap<String, Has>>>;

pub async fn run() -> Out {
    let all = All::default();
    let (to, answers) = std::sync::mpsc::channel::<Json>();
    // Threads of their own: at the end nobody waits for one that still reads.
    let writer = std::thread::spawn(move || {
        let mut out = std::io::stdout().lock();
        for a in answers {
            if writeln!(out, "{a}").and_then(|()| out.flush()).is_err() {
                break;
            }
        }
    });
    let (line, mut lines) = mpsc::channel::<String>(64);
    std::thread::spawn(move || {
        for l in std::io::stdin().lock().lines().map_while(Result::ok) {
            if line.blocking_send(l).is_err() {
                break;
            }
        }
    });
    let (mut calls, mut signals) = (JoinSet::new(), Signals::new()?);
    loop {
        tokio::select! {
            l = lines.recv() => {
                let Some(l) = l else { break };
                if l.trim().is_empty() {
                    continue;
                }
                let (to, all) = (to.clone(), all.clone());
                calls.spawn(async move { drop(to.send(answer(&all, &l).await)) });
            }
            // Ctrl-C reaches the tests as well. They end when they like, and then our input ends.
            n = signals.next() => if n != SignalKind::interrupt().as_raw_value() {
                break;
            },
            Some(_) = calls.join_next() => {}
        }
    }
    calls.shutdown().await;
    let mut going = JoinSet::new();
    for (path, h) in std::mem::take(&mut *all.lock().unwrap()) {
        going.spawn(async move { (path, give(&h.view).await) });
    }
    while let Some(r) = going.join_next().await {
        if let Ok((path, Err(f))) = r {
            eprintln!(
                "{path} could not be given back: {}. That happens by itself in at most 10 minutes",
                f.text
            );
        }
    }
    drop(to);
    let _ = writer.join();
    Ok((String::new(), 0))
}

async fn answer(all: &All, line: &str) -> Json {
    let bad = |id: Json, f: Fault| json!({"id": id, "error": {"code": f.code, "text": f.text, "fix": f.fix}});
    let a: Asked = match serde_json::from_str(line) {
        Ok(a) => a,
        Err(e) => {
            // With its number, so that nobody waits for ever.
            let id = serde_json::from_str::<Json>(line).ok().and_then(|j| j.get("id").cloned());
            let f = Fault::new("BadRequest", format!("this version does not understand the question: {e}"));
            let fix = "take a library and a program of the same release";
            return bad(id.unwrap_or(Json::Null), f.fix(fix));
        }
    };
    match call(all, a.call).await {
        Ok(is) => json!({"id": a.id, "is": is}),
        Err(f) => bad(a.id.into(), f),
    }
}
fn known<T>(all: &All, path: &str, f: impl FnOnce(&mut Has) -> T) -> Result<T, Fault> {
    let mut all = all.lock().unwrap();
    let none = || Fault::new("NotTaken", format!("this process does not have {path}")).fix("take one first");
    all.get_mut(path).map(f).ok_or_else(none)
}
async fn call(all: &All, c: Call) -> Result<Json, Fault> {
    let done = json!({});
    match c {
        Call::Hello => Ok(json!({"protocol": PROTOCOL, "version": kermanich_proto::version::NAME})),
        Call::Take { pool, namespace, wait } => {
            let view = take(&pool, namespace, lease_ms(), for_wait(wait.as_deref())?).await?;
            let is = json!({"env": view.namespace, "name": view.name, "commit": view.commit});
            let mut tasks = JoinSet::new();
            let v = view.clone();
            tasks.spawn(async move { keeps(&v).await });
            let h = Has { view, tasks, ports: BTreeMap::new() };
            all.lock().unwrap().insert(h.view.namespace.clone(), h);
            Ok(is)
        }
        Call::Patch { env: path, object, set, wait } => {
            known(all, &path, |_| ())?;
            let one = |(p, v): (String, Json)| {
                let at = patch::path_of(&p).ok_or_else(|| usage(format!("`{p}` is no path of a field")))?;
                Ok((at, Value::from_json(&v)))
            };
            let set = set.into_iter().map(one).collect::<Result<Vec<_>, Fault>>()?;
            patch::lay(&path, &object, set, for_wait(wait.as_deref())?).await?;
            Ok(done)
        }
        Call::Address { env: path, object, port } => {
            let key = (object, port);
            let at = match known(all, &path, |h| h.ports.get(&key).copied())? {
                Some(at) => at,
                None => {
                    let mut tasks = JoinSet::new();
                    let at = connect::lead(&path, &key.0, port, &mut tasks).await?;
                    known(all, &path, |h| {
                        h.tasks.spawn(async move { while tasks.join_next().await.is_some() {} });
                        *h.ports.entry(key).or_insert(at)
                    })?
                }
            };
            Ok(json!({"host": at.ip().to_string(), "port": at.port()}))
        }
        Call::Secret { env: path, object, key } => {
            known(all, &path, |_| ())?;
            let bytes = secret(&path, &object, &key).await?;
            let text = String::from_utf8(bytes.reveal().to_vec()).map_err(|_| {
                Fault::new("NotText", format!("`{key}` of {object} is no text, and only text can be shown"))
            })?;
            Ok(json!({"value": text}))
        }
        Call::Logs { env: path, object, lines } => {
            known(all, &path, |_| ())?;
            let of = logs::Of {
                namespace: path,
                label: object,
                container: None,
                tail: lines.unwrap_or(200),
                follow: false,
                times: false,
            };
            Ok(json!({"text": logs::past(&of).await?}))
        }
        Call::Reset { env: path, wait } => {
            known(all, &path, |_| ())?;
            let e = taken(EnvRequest::Reset { environment: path, give: false }).await?;
            until_ready(e, for_wait(wait.as_deref())?).await?;
            Ok(done)
        }
        Call::Give { env: path } => {
            let h = all.lock().unwrap().remove(&path);
            // Twice is no fault: a block that ends gives back what the test may have given back already.
            if let Some(h) = h {
                give(&h.view).await?;
            }
            Ok(done)
        }
    }
}
