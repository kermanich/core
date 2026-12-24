//! `kermanich env run`: one command with an environment of its own.
use super::{patience, take, taken};
use crate::{
    Out, connect,
    newcomer::passes,
    patch::{self, Set, field},
    show::clean,
    usage,
};
use kermanich_proto::{
    Fault,
    env::{EnvRequest, EnvView},
};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    io::IsTerminal,
    net::SocketAddr,
    os::unix::process::ExitStatusExt,
    time::{Duration, Instant},
};
use tokio::{
    signal::unix::{Signal, SignalKind, signal},
    task::JoinSet,
};

/// So long an environment stays taken after its computer was lost.
const LEASE: Duration = Duration::from_secs(600);
const RENEW: Duration = Duration::from_secs(180);
pub fn lease_ms() -> u64 {
    u64::try_from(LEASE.as_millis()).expect("ten minutes")
}

#[derive(clap::Args)]
pub struct Run {
    /// Name of the pool.
    pool: String,
    /// Of the pool. Not needed when the name is unique.
    #[arg(short, long, env = "KERMANICH_NAMESPACE")]
    namespace: Option<String>,
    /// Lay a change over it first, such as Service/payments:image=ghcr.io/acme/payments@sha256:…. Can be repeated.
    #[arg(long, value_name = "OBJECT:PATH=VALUE")]
    patch: Vec<String>,
    /// Lead a free port of this computer to an object there, such as Service/web, or Service/web:8080 if it has
    /// several ports. The command finds host and port in KERMANICH_SERVICE_WEB. Can be repeated.
    #[arg(long, value_name = "OBJECT")]
    connect: Vec<String>,
    /// How long to wait for a free environment, and for the changes to serve. 0: not at all.
    #[arg(long, value_name = "TIME", default_value = "10m")]
    wait: String,
    /// The command and its arguments.
    #[arg(last = true, required = true)]
    command: Vec<OsString>,
}

/// What ends a command from outside. None of them ends this program before the environment is given back.
pub struct Signals([(Signal, SignalKind); 3]);
impl Signals {
    pub fn new() -> Result<Signals, Fault> {
        let one = |k| match signal(k) {
            Ok(s) => Ok((s, k)),
            Err(e) => Err(usage(format!("signals of this computer: {e}"))),
        };
        Ok(Signals([
            one(SignalKind::interrupt())?,
            one(SignalKind::terminate())?,
            one(SignalKind::hangup())?,
        ]))
    }
    pub async fn next(&mut self) -> i32 {
        let [(a, x), (b, y), (c, z)] = &mut self.0;
        tokio::select! {
            _ = a.recv() => x.as_raw_value(),
            _ = b.recv() => y.as_raw_value(),
            _ = c.recv() => z.as_raw_value(),
        }
    }
}
fn code_of(signal: i32) -> u8 {
    u8::try_from(128 + signal).unwrap_or(1)
}

/// Objects with what to change in them, in their order.
fn changes(all: &[String]) -> Result<Vec<(String, Set)>, Fault> {
    let mut out: Vec<(String, Set)> = vec![];
    for text in all {
        let parts = text.split_once(':').filter(|(o, set)| o.contains('/') && set.contains('='));
        let Some((object, set)) = parts else {
            return Err(usage(format!("--patch {text}: write it like Service/shop:copies=3")));
        };
        match out.iter_mut().find(|(o, _)| o == object) {
            Some((_, l)) => l.push(field(set)?),
            None => out.push((object.into(), vec![field(set)?])),
        }
    }
    Ok(out)
}
fn port_of(text: &str) -> Result<(&str, Option<u16>), Fault> {
    let bad = || usage(format!("--connect {text}: write it like Service/shop or Service/shop:8080"));
    let (object, port) = match text.split_once(':') {
        Some((o, p)) => (o, Some(p.parse().map_err(|_| bad())?)),
        None => (text, None),
    };
    if object.contains('/') { Ok((object, port)) } else { Err(bad()) }
}
/// `Service/web-shop` is `KERMANICH_SERVICE_WEB_SHOP`.
fn variable(text: &str) -> String {
    let one = |c: char| if c.is_ascii_alphanumeric() { c.to_ascii_uppercase() } else { '_' };
    format!("KERMANICH_{}", text.chars().map(one).collect::<String>())
}

pub async fn run(c: Run) -> Out {
    let (patches, wait) = (changes(&c.patch)?, patience(&c.wait)?);
    let mut leads = BTreeMap::new();
    for text in &c.connect {
        if leads.insert(variable(text), port_of(text)?).is_some() {
            return Err(usage(format!("--connect {text}: its variable {} is there twice", variable(text))));
        }
    }
    let mut signals = Signals::new()?;
    let e = tokio::select! {
        e = take(&c.pool, c.namespace.clone(), lease_ms(), wait) => e?,
        n = signals.next() => return Ok((String::new(), code_of(n))),
    };
    eprintln!("You have {}", clean(&e.namespace));
    let end = tokio::select! {
        end = inside(&c.command, &e, patches, &leads, wait, &mut signals) => end,
        () = keeps(&e) => unreachable!("it goes on for ever"),
    };
    match give(&e).await {
        Ok(()) => eprintln!("{} is given back", clean(&e.namespace)),
        Err(f) => eprintln!(
            "{} could not be given back: {}. That happens by itself in at most 10 minutes",
            clean(&e.namespace),
            clean(&f.text)
        ),
    }
    end.map(|code| (String::new(), code))
}
/// Says again and again that we are still here.
pub async fn keeps(e: &EnvView) {
    let for_ms = lease_ms();
    let mut said = String::new();
    loop {
        tokio::time::sleep(RENEW).await;
        let q = EnvRequest::Renew { environment: e.namespace.clone(), for_ms };
        if let Err(f) = taken(q).await
            && f.text != said
        {
            eprintln!("{} cannot be had for longer: {}", clean(&e.namespace), clean(&f.text));
            said = f.text;
        }
    }
}
/// Another member may take the lead just now.
pub async fn give(e: &EnvView) -> Result<(), Fault> {
    let began = Instant::now();
    loop {
        match taken(EnvRequest::Reset { environment: e.namespace.clone(), give: true }).await {
            Err(f) if passes(&f) && began.elapsed() < Duration::from_secs(20) => {
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
            // The answer to the first question was lost.
            Err(f) if f.code == "NotTaken" => return Ok(()),
            r => return r.map(drop),
        }
    }
}
async fn inside(
    command: &[OsString],
    e: &EnvView,
    patches: Vec<(String, Set)>,
    leads: &BTreeMap<String, (&str, Option<u16>)>,
    wait: Duration,
    signals: &mut Signals,
) -> Result<u8, Fault> {
    let mut open = JoinSet::new();
    let ready = async {
        for (object, set) in patches {
            patch::lay(&e.namespace, &object, set, wait).await?;
        }
        let mut at: BTreeMap<&str, SocketAddr> = BTreeMap::new();
        for (name, (object, port)) in leads {
            at.insert(name, connect::lead(&e.namespace, object, *port, &mut open).await?);
        }
        Ok::<_, Fault>(at)
    };
    let at = tokio::select! {
        at = ready => at?,
        n = signals.next() => return Ok(code_of(n)),
    };
    let mut p = tokio::process::Command::new(&command[0]);
    p.args(&command[1..]).env("KERMANICH_ENV", &e.namespace).env("KERMANICH_NAMESPACE", &e.namespace);
    p.envs(at.iter().map(|(name, at)| (name, at.to_string())));
    let mut p = p.spawn().map_err(|x| usage(format!("{}: {x}", command[0].display())))?;
    let mut told = false;
    loop {
        tokio::select! {
            s = p.wait() => {
                let s = s.map_err(|x| usage(format!("{}: {x}", command[0].display())))?;
                let code = s.code().and_then(|c| u8::try_from(c).ok());
                return Ok(code.unwrap_or_else(|| s.signal().map_or(1, code_of)));
            }
            // Whoever says it twice means it. A CI does so before it kills us as well.
            n = signals.next() => if std::mem::replace(&mut told, true) {
                let _ = p.start_kill();
            } else {
                // At a terminal, Ctrl-C reaches the command by itself.
                if n != SignalKind::interrupt().as_raw_value() || !std::io::stdin().is_terminal() {
                    pass_on(p.id(), n);
                }
            }
        }
    }
}
fn pass_on(to: Option<u32>, n: i32) {
    let to = to.and_then(|p| i32::try_from(p).ok()).and_then(rustix::process::Pid::from_raw);
    if let (Some(p), Some(n)) = (to, rustix::process::Signal::from_named_raw(n)) {
        let _ = rustix::process::kill_process(p, n);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changes_of_one_object_come_together() {
        let all = ["Service/a:image=x@sha256:1", "Service/b:copies=2", "Service/a:env.URL=http://c:80/"];
        let l = changes(&all.map(String::from)).unwrap();
        let set = |t: &str| field(t).unwrap();
        let a = vec![set("image=x@sha256:1"), set("env.URL=http://c:80/")];
        assert_eq!(l, [("Service/a".into(), a), ("Service/b".into(), vec![set("copies=2")])]);
        for bad in ["Service/a", "image=x", "a:copies=2", "Service/a:copies"] {
            assert_eq!(changes(&[bad.into()]).unwrap_err().code, usage("").code, "{bad}");
        }
    }
    #[test]
    fn an_object_has_a_variable() {
        assert_eq!(variable("Service/web-shop"), "KERMANICH_SERVICE_WEB_SHOP");
        assert_eq!(variable("Service/web:8080"), "KERMANICH_SERVICE_WEB_8080");
        assert_eq!(port_of("Service/web:8080").unwrap(), ("Service/web", Some(8080)));
        assert_eq!(port_of("Postgres/db").unwrap(), ("Postgres/db", None));
        assert!(port_of("web").is_err() && port_of("Service/web:http").is_err());
    }
}
