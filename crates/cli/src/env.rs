//! `kermanich env`: environments for test engineers. Only in installations for tests. Captures hold what the disks of a
//! namespace have at one moment, and pools make environments from them.
use crate::{
    Out, SHORT, ask,
    show::{Paint, clean, table, time},
    unexpected, usage,
};
use kermanich_model::{Id, units};
use kermanich_proto::{
    Fault,
    client::{Reply, Request},
    env::{CaptureView, EnvReply, EnvRequest, EnvView, PoolView, Stage, Taken},
    secrets::Hidden,
};
use serde_json::json;
use std::time::{Duration, Instant};

mod run;
mod serve;

#[derive(clap::Subcommand)]
pub enum EnvCommand {
    /// Hold what the disks of a namespace have at one moment.
    ///
    /// All programs there stop, those that use something before what they use, and start again as soon as the copies are
    /// made. The command waits for that. If it is broken off, the capture goes on. Exit code: 0 it is there, 1 it was
    /// given up; with `--plan` 2, because there is something to do.
    Capture {
        /// Such as /test/shop. The namespaces below it belong to it.
        namespace: String,
        #[arg(long)]
        name: String,
        /// Leave the data of this one out, such as Volume/photos. Can be repeated.
        #[arg(long, value_name = "OBJECT")]
        without: Vec<String>,
        /// Only show what it would hold, and what stops for it.
        #[arg(long)]
        plan: bool,
    },
    /// The captures, how far they are and what they hold.
    Captures {
        #[arg(short, long, env = "KERMANICH_NAMESPACE")]
        namespace: Option<String>,
    },
    /// Delete a capture, or an environment that somebody kept. The disks go only with a signature.
    Drop {
        /// Of a capture, from `kermanich env captures`. Or the path of a kept environment, such as /test/shop-3.
        name: String,
        /// Of the capture.
        #[arg(short, long, env = "KERMANICH_NAMESPACE")]
        namespace: Option<String>,
    },
    /// Get an environment for yourself. Prints its namespace, and nothing else.
    ///
    /// If none is free, it waits. Whoever has the fewest is next, then whoever has waited longest.
    Take {
        /// Name of the pool.
        pool: String,
        /// Of the pool. Not needed when the name is unique.
        #[arg(short, long, env = "KERMANICH_NAMESPACE")]
        namespace: Option<String>,
        /// How long you have it, such as 30m. Default: 1h, or the longest time of the pool.
        #[arg(long = "for", value_name = "TIME")]
        time: Option<String>,
        /// How long to wait for a free one. 0: not at all.
        #[arg(long, value_name = "TIME", default_value = "10m")]
        wait: String,
    },
    /// Run a command with an environment of its own, and give it back whatever happens.
    ///
    /// The command finds the environment in KERMANICH_ENV and KERMANICH_NAMESPACE, so `kermanich` in it needs no
    /// namespace. Its exit code is that of this command. It is given back also after Ctrl-C, and 10 minutes after
    /// this computer was lost.
    Run(run::Run),
    /// For the libraries: environments for one test process, with questions and answers as lines of JSON.
    ///
    /// Everything that it has taken is given back as soon as its input ends, also when the test process was killed.
    #[command(hide = true)]
    Serve,
    /// Give an environment back. Everything that was done in it goes.
    Give {
        /// Its namespace, such as /test/shop-3.
        #[arg(env = "KERMANICH_ENV")]
        environment: String,
    },
    /// Have it for longer, counted from now.
    Renew {
        /// Its namespace, such as /test/shop-3.
        #[arg(env = "KERMANICH_ENV")]
        environment: String,
        /// Default: 1h. Never more in all than the longest time of the pool.
        #[arg(long = "for", value_name = "TIME")]
        time: Option<String>,
    },
    /// Back to how it was when you took it: disks, files and patches. You keep it.
    Reset {
        /// Its namespace, such as /test/shop-3.
        #[arg(env = "KERMANICH_ENV")]
        environment: String,
        /// How long to wait until it can be used again. 0: not at all.
        #[arg(long, value_name = "TIME", default_value = "10m")]
        wait: String,
    },
    /// Take it out of the pool for ever, for example to look at a fault. From then on deleting its data needs a signature.
    Keep {
        /// Its namespace, such as /test/shop-3.
        #[arg(env = "KERMANICH_ENV")]
        environment: String,
        #[arg(long)]
        why: String,
    },
    /// The pools with their environments, who has them and until when.
    List {
        /// Only below this one.
        #[arg(short, long, env = "KERMANICH_NAMESPACE")]
        namespace: Option<String>,
    },
}
impl EnvCommand {
    pub fn changes(&self) -> bool {
        match self {
            EnvCommand::Capture { plan, .. } => !plan,
            EnvCommand::Captures { .. } | EnvCommand::List { .. } => false,
            _ => true,
        }
    }
}

pub async fn run(c: EnvCommand, json: bool, p: &Paint) -> Out {
    match c {
        EnvCommand::Capture { namespace, name, without, plan } => {
            let q = EnvRequest::Capture { namespace: namespace.clone(), name: name.clone(), without, plan };
            let first = captures(q).await?.pop().ok_or_else(unexpected)?;
            if plan {
                return Ok((if json { as_json(&[first]) } else { planned(&first) }, 2));
            }
            let last = wait(first).await?;
            let code = u8::from(last.stage != Some(Stage::Done));
            Ok((if json { as_json(&[last]) } else { list(&[last], p) }, code))
        }
        EnvCommand::Captures { namespace } => {
            let all = captures(EnvRequest::Captures { namespace }).await?;
            Ok((if json { as_json(&all) } else { list(&all, p) }, 0))
        }
        EnvCommand::Drop { name, namespace } => {
            let q = match (name.starts_with('/'), namespace) {
                (true, _) => EnvRequest::DropEnvironment { environment: name },
                (false, Some(namespace)) => EnvRequest::DropCapture { namespace, name },
                (false, None) => {
                    let e = usage(format!("in which namespace is the capture {name}?"));
                    return Err(e.fix("add --namespace: `kermanich env captures` shows it"));
                }
            };
            match ask(Request::Env(q), SHORT).await? {
                Reply::Done(t) => Ok((clean(&t) + "\n", 0)),
                _ => Err(unexpected()),
            }
        }
        EnvCommand::Take { pool, namespace, time: long, wait } => {
            let e = take(&pool, namespace, for_ms(long.as_deref())?, patience(&wait)?).await?;
            eprintln!(
                "You have {} until {}. Give it back: kermanich env give {0}",
                clean(&e.namespace),
                time(e.until)
            );
            Ok((if json { one_as_json(&e) } else { format!("{}\n", clean(&e.namespace)) }, 0))
        }
        EnvCommand::Run(c) => run::run(c).await,
        EnvCommand::Serve => serve::run().await,
        EnvCommand::Give { environment } => {
            let e = taken(EnvRequest::Reset { environment, give: true }).await?;
            Ok((if json { one_as_json(&e) } else { format!("{} is given back\n", clean(&e.namespace)) }, 0))
        }
        EnvCommand::Renew { environment, time: long } => {
            let e = taken(EnvRequest::Renew { environment, for_ms: for_ms(long.as_deref())? }).await?;
            let text = format!("You have {} until {}\n", clean(&e.namespace), time(e.until));
            Ok((if json { one_as_json(&e) } else { text }, 0))
        }
        EnvCommand::Reset { environment, wait } => {
            let wait = patience(&wait)?;
            let e = taken(EnvRequest::Reset { environment, give: false }).await?;
            let e = if wait.is_zero() { e } else { until_ready(e, wait).await? };
            let text = match e.stage.as_str() {
                "Ready" => format!("{} is as it was\n", clean(&e.namespace)),
                _ => format!("{} is being reset\n", clean(&e.namespace)),
            };
            Ok((if json { one_as_json(&e) } else { text }, 0))
        }
        EnvCommand::Keep { environment, why } => {
            let e = taken(EnvRequest::Keep { environment, why }).await?;
            let text = format!(
                "{0} is out of the pool, and an ordinary namespace from now on. Delete it: kermanich env drop {0}\n",
                clean(&e.namespace)
            );
            Ok((if json { one_as_json(&e) } else { text }, 0))
        }
        EnvCommand::List { namespace } => {
            let all = pools(namespace).await?;
            Ok((if json { pools_as_json(&all) } else { in_pools(&all, p) }, 0))
        }
    }
}
/// 0 lets the core choose.
fn for_ms(t: Option<&str>) -> Result<u64, Fault> {
    let Some(t) = t else { return Ok(0) };
    let ms = units::duration(t).filter(|ms| *ms > 0);
    ms.ok_or_else(|| usage(format!("`{t}` is no time: write 30m or 2h")))
}
fn patience(t: &str) -> Result<Duration, Fault> {
    if t == "0" {
        return Ok(Duration::ZERO);
    }
    units::duration(t)
        .map(Duration::from_millis)
        .ok_or_else(|| usage(format!("`{t}` is no time: write 30s or 10m")))
}
/// For whoever says nothing about how long to wait.
fn for_wait(t: Option<&str>) -> Result<Duration, Fault> {
    patience(t.unwrap_or("10m"))
}
async fn secret(namespace: &str, label: &str, key: &str) -> Result<Hidden, Fault> {
    let q = EnvRequest::Secret { namespace: namespace.into(), label: label.into(), key: key.into() };
    match ask(Request::Env(q), SHORT).await? {
        Reply::Env(EnvReply::Secret(h)) => Ok(h),
        _ => Err(unexpected()),
    }
}
async fn pools(namespace: Option<String>) -> Result<Vec<PoolView>, Fault> {
    match ask(Request::Env(EnvRequest::Pools { namespace }), SHORT).await? {
        Reply::Env(EnvReply::Pools(l)) => Ok(l),
        _ => Err(unexpected()),
    }
}
async fn taken(q: EnvRequest) -> Result<EnvView, Fault> {
    match ask(Request::Env(q), SHORT).await? {
        Reply::Env(EnvReply::Taken(Taken::Has(e))) => Ok(e),
        _ => Err(unexpected()),
    }
}
/// Which one is meant, if nobody says where it is.
fn only(all: &[PoolView], pool: &str) -> Result<String, Fault> {
    let named: Vec<&PoolView> = all.iter().filter(|p| p.name == pool).collect();
    match named[..] {
        [one] => Ok(one.namespace.clone()),
        [] => Err(Fault::new("NotFound", format!("there is no pool {pool} that you may see"))
            .fix("kermanich env list")),
        _ => {
            let at: Vec<&str> = named.iter().map(|p| p.namespace.as_str()).collect();
            Err(usage(format!("there are several pools {pool}: in {}", clean(&at.join(", "))))
                .fix("add --namespace"))
        }
    }
}
/// Asks until one is free. The questions say that we are still there: after 30 seconds without one the place is lost.
async fn take(pool: &str, namespace: Option<String>, for_ms: u64, wait: Duration) -> Result<EnvView, Fault> {
    let namespace = match namespace {
        Some(n) => n,
        None => only(&pools(None).await?, pool)?,
    };
    let request = Id::fresh().to_string();
    let (began, mut said, mut cut) = (Instant::now(), String::new(), 0);
    loop {
        let q = EnvRequest::Take {
            namespace: namespace.clone(),
            pool: pool.into(),
            request: request.clone(),
            for_ms,
        };
        let last = match ask(Request::Env(q), SHORT).await {
            Ok(Reply::Env(EnvReply::Taken(Taken::Has(e)))) => return Ok(e),
            Ok(Reply::Env(EnvReply::Taken(Taken::Waits { before, pool }))) => {
                cut = 0;
                let now = waits(before, &pool);
                if now != said && !wait.is_zero() {
                    eprintln!("  {now}");
                }
                said = now;
                let who = held_by(&pool);
                Fault::new("NoEnvironment", format!("none is free: {said}{who}")).fix("kermanich env list")
            }
            Ok(_) => return Err(unexpected()),
            // Another member takes the lead. The answer may be lost, and the same question gives the same environment.
            Err(f) if cut < 10 && crate::newcomer::passes(&f) => {
                cut += 1;
                f
            }
            Err(f) => return Err(f),
        };
        if began.elapsed() >= wait {
            return Err(last);
        }
        tokio::time::sleep(Duration::from_secs(3)).await;
    }
}
fn waits(before: u32, p: &PoolView) -> String {
    let ahead = match before {
        0 => "you are next".into(),
        n => format!("{n} before you"),
    };
    if p.trouble.is_empty() { ahead } else { format!("{ahead}. The pool: {}", clean(&p.trouble)) }
}
fn held_by(p: &PoolView) -> String {
    let one = |e: &EnvView| format!("{} until {}", clean(&e.holder), time(e.until));
    let all: Vec<String> = p.environments.iter().filter(|e| !e.holder.is_empty()).map(one).collect();
    if all.is_empty() { String::new() } else { format!(". Taken by {}", all.join(", ")) }
}
async fn until_ready(mut e: EnvView, wait: Duration) -> Result<EnvView, Fault> {
    let began = Instant::now();
    loop {
        match e.stage.as_str() {
            "Ready" => return Ok(e),
            "Unfit" | "Leaving" => {
                let text = format!("{} cannot be used any more: {}", e.namespace, clean(&e.why));
                return Err(Fault::new("Unfit", text).fix("take another one: `kermanich env take`"));
            }
            s if began.elapsed() >= wait => {
                let text = format!("{} is not ready yet: {s}", e.namespace);
                return Err(Fault::new("NotReady", text).fix("kermanich env list"));
            }
            _ => tokio::time::sleep(Duration::from_secs(1)).await,
        }
        let Ok(all) = pools(None).await else { continue };
        let gone = || {
            Fault::new("NotFound", format!("{} is gone", e.namespace))
                .fix("take another one: `kermanich env take`")
        };
        let mut all = all.into_iter().flat_map(|p| p.environments);
        e = all.find(|x| x.namespace == e.namespace).ok_or_else(gone)?;
    }
}
fn in_pools(all: &[PoolView], p: &Paint) -> String {
    if all.is_empty() {
        return "no pools\n".into();
    }
    let mut out = String::new();
    for x in all {
        let (name, space) = (clean(&x.name), clean(&x.namespace));
        out += &match name.as_str() {
            "" => format!("kept in {space}, and their pool is gone\n"),
            _ => format!(
                "{name} in {space}: from {} of {}, {} prepared, {} at most\n",
                clean(&x.capture),
                clean(&x.of),
                x.ready,
                x.most
            ),
        };
        if !x.trouble.is_empty() {
            out += &format!("  {}\n", p.bad(&clean(&x.trouble)));
        }
        let mut rows = vec![];
        for e in &x.environments {
            let who = match e.holder.as_str() {
                "" if e.kept && e.keeper.is_empty() => "kept".into(),
                "" if e.kept => format!("kept by {}, {}", clean(&e.keeper), room(e.bytes)),
                "" => "free".into(),
                h => format!("{} until {}", clean(h), time(e.until)),
            };
            let patches = match e.patches {
                0 => String::new(),
                1 => "1 patch".into(),
                n => format!("{n} patches"),
            };
            let row = vec![
                format!("  {}", clean(&e.namespace)),
                clean(&e.stage).to_lowercase(),
                who,
                patches,
                clean(&e.why),
            ];
            rows.push(row);
        }
        if !rows.is_empty() {
            out += &table(&rows);
        }
        for w in &x.waiting {
            out += &format!("  {} waits since {}\n", clean(&w.who), time(w.since));
        }
    }
    out
}
fn env_json(e: &EnvView) -> serde_json::Value {
    json!({
        "name": e.name, "namespace": e.namespace, "stage": e.stage, "since": e.since, "commit": e.commit,
        "holder": e.holder, "until": e.until, "patches": e.patches, "kept": e.kept, "why": e.why,
        "keeper": e.keeper, "bytes": e.bytes,
    })
}
fn one_as_json(e: &EnvView) -> String {
    format!("{:#}\n", env_json(e))
}
fn pools_as_json(all: &[PoolView]) -> String {
    let one = |p: &PoolView| {
        let waiting: Vec<_> = p.waiting.iter().map(|w| json!({"who": w.who, "since": w.since})).collect();
        json!({
            "namespace": p.namespace, "name": p.name, "of": p.of, "capture": p.capture, "ready": p.ready,
            "most": p.most, "environments": p.environments.iter().map(env_json).collect::<Vec<_>>(),
            "waiting": waiting, "trouble": p.trouble,
        })
    };
    format!("{:#}\n", json!({"pools": all.iter().map(one).collect::<Vec<_>>()}))
}
async fn captures(q: EnvRequest) -> Result<Vec<CaptureView>, Fault> {
    match ask(Request::Env(q), SHORT).await? {
        Reply::Env(EnvReply::Captures(l)) => Ok(l),
        _ => Err(unexpected()),
    }
}
/// Until it is there or given up. The core makes it, also without us.
async fn wait(mut c: CaptureView) -> Result<CaptureView, Fault> {
    let mut said = String::new();
    loop {
        let now = format!("{}{}", stage(c.stage), because(&c));
        if now != said {
            eprintln!("  {now}");
            said = now;
        }
        if matches!(c.stage, None | Some(Stage::Done | Stage::GivenUp)) {
            return Ok(c);
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
        // Another member may take the lead meanwhile. The capture goes on there.
        let Ok(all) = captures(EnvRequest::Captures { namespace: Some(c.namespace.clone()) }).await else {
            continue;
        };
        c = all
            .into_iter()
            .find(|x| (&x.namespace, &x.name) == (&c.namespace, &c.name))
            .ok_or_else(|| Fault::new("NotFound", format!("somebody has deleted the capture {}", c.name)))?;
    }
}
fn stage(s: Option<Stage>) -> &'static str {
    match s {
        None => "only a plan",
        Some(Stage::Stopping) => "programs stop",
        Some(Stage::Closing) => "disks are closed",
        Some(Stage::Copying) => "copies are made",
        Some(Stage::Done) => "complete",
        Some(Stage::GivenUp) => "given up, and of no use",
    }
}
fn because(c: &CaptureView) -> String {
    if c.why.is_empty() { String::new() } else { format!(": {}", clean(&c.why)) }
}
fn disks(c: &CaptureView) -> String {
    let one = |d: &kermanich_proto::env::CapturedDisk| {
        format!("  {} on {}, {}\n", clean(&d.label), clean(&d.machine), room(d.bytes))
    };
    c.disks.iter().map(one).collect()
}
fn room(bytes: u64) -> String {
    match bytes >> 30 {
        0 => format!("{} MiB", bytes >> 20),
        1..=9 => format!("{:.1} GiB", bytes as f64 / (1u64 << 30) as f64),
        n => format!("{n} GiB"),
    }
}
fn left_out(c: &CaptureView) -> String {
    if c.without.is_empty() { String::new() } else { format!("  without {}\n", clean(&c.without.join(", "))) }
}
fn planned(c: &CaptureView) -> String {
    let stops = match c.stops.is_empty() {
        true => "Nothing runs there, so nothing stops.\n".into(),
        false => format!("These stop, in this order, and start again: {}\n", clean(&c.stops.join(", "))),
    };
    format!(
        "{} in {} would hold:\n{}{}{stops}Nothing was changed.\n",
        clean(&c.name),
        clean(&c.namespace),
        disks(c),
        left_out(c)
    )
}
fn list(all: &[CaptureView], p: &Paint) -> String {
    if all.is_empty() {
        return "no captures\n".into();
    }
    let mut out = String::new();
    for c in all {
        let how = format!("{}{}", stage(c.stage), because(c));
        let how = if c.stage == Some(Stage::GivenUp) { p.bad(&how) } else { how };
        let from =
            if c.commit.is_empty() { String::new() } else { format!(", commit {:.8}", clean(&c.commit)) };
        out += &format!("{} in {}: {how}\n", clean(&c.name), clean(&c.namespace));
        out += &format!("  by {} at {}{from}\n{}{}", clean(&c.by), time(c.began), disks(c), left_out(c));
        if !c.killed.is_empty() {
            out += &format!(
                "  did not end by themselves, so their data is as after a power cut: {}\n",
                clean(&c.killed.join(", "))
            );
        }
        if c.stage == Some(Stage::GivenUp) {
            out += &format!(
                "  next: kermanich env drop {} --namespace {}\n",
                clean(&c.name),
                clean(&c.namespace)
            );
        }
    }
    out
}
fn as_json(all: &[CaptureView]) -> String {
    let stage = |s: Option<Stage>| {
        s.map(|s| match s {
            Stage::Stopping => "stopping",
            Stage::Closing => "closing",
            Stage::Copying => "copying",
            Stage::Done => "done",
            Stage::GivenUp => "givenUp",
        })
    };
    let one = |c: &CaptureView| {
        let disk = |d: &kermanich_proto::env::CapturedDisk| json!({"object": d.label, "machine": d.machine, "bytes": d.bytes});
        json!({
            "namespace": c.namespace, "name": c.name, "stage": stage(c.stage), "by": c.by, "began": c.began,
            "ended": c.ended, "commit": c.commit, "disks": c.disks.iter().map(disk).collect::<Vec<_>>(),
            "stops": c.stops, "without": c.without, "killed": c.killed, "why": c.why,
        })
    };
    format!("{:#}\n", json!({"captures": all.iter().map(one).collect::<Vec<_>>()}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use kermanich_proto::env::{CapturedDisk, WaitView};
    #[test]
    fn a_pool_says_who_has_what_and_what_is_wrong() {
        let e = |name: &str, holder: &str, stage: &str| EnvView {
            name: name.into(),
            namespace: format!("/test/{name}"),
            stage: stage.into(),
            since: 0,
            commit: "1a2b3c4d5e6f".into(),
            holder: holder.into(),
            until: 1_800_000_000_000,
            patches: u32::from(!holder.is_empty()),
            kept: name == "shop-3",
            why: String::new(),
            keeper: if name == "shop-3" { "ann".into() } else { String::new() },
            bytes: if name == "shop-3" { 12 << 30 } else { 0 },
        };
        let mut x = PoolView {
            namespace: "/test".into(),
            name: "shop".into(),
            of: "/test".into(),
            capture: "seeded".into(),
            ready: 1,
            most: 4,
            environments: vec![
                e("shop-1", "ann", "Ready"),
                e("shop-2", "", "Making"),
                e("shop-3", "", "Ready"),
            ],
            waiting: vec![WaitView { who: "bob".into(), since: 1_800_000_000_000 }],
            trouble: String::new(),
        };
        let t = in_pools(&[x.clone()], &Paint(false));
        for part in [
            "shop in /test: from seeded of /test, 1 prepared, 4 at most\n",
            "ann until 2027-01-15 08:00:00",
            "1 patch",
            "making",
            "kept by ann, 12 GiB",
            "bob waits since",
        ] {
            assert!(t.contains(part), "{part} is not in\n{t}");
        }
        let alone =
            PoolView { name: String::new(), environments: vec![e("shop-3", "", "Ready")], ..x.clone() };
        let t = in_pools(&[alone], &Paint(false));
        assert!(
            t.starts_with("kept in /test, and their pool is gone\n") && t.contains("kept by ann, 12 GiB"),
            "{t}"
        );
        assert_eq!(waits(0, &x), "you are next");
        assert_eq!(held_by(&x), ". Taken by ann until 2027-01-15 08:00:00");
        x.trouble = "there is no complete capture seeded".into();
        assert_eq!(waits(2, &x), "2 before you. The pool: there is no complete capture seeded");
        assert_eq!(only(&[x.clone()], "shop").unwrap(), "/test");
        assert_eq!(only(&[x.clone()], "other").unwrap_err().code, "NotFound");
        assert!(only(&[x.clone(), x], "shop").unwrap_err().text.contains("several"));
        assert_eq!((for_ms(None).unwrap(), for_ms(Some("2h")).unwrap()), (0, 7_200_000));
        assert!(for_ms(Some("0s")).is_err() && for_ms(Some("soon")).is_err());
        assert_eq!(
            (patience("0").unwrap(), patience("90s").unwrap()),
            (Duration::ZERO, Duration::from_secs(90))
        );
    }
    #[test]
    fn the_list_says_what_it_holds_and_what_is_wrong() {
        let disk = CapturedDisk {
            label: "Volume/uploads".into(),
            machine: "m1".into(),
            bytes: 5 * 1024 * 1024 * 1024,
        };
        let mut c = CaptureView {
            namespace: "/test/shop".into(),
            name: "seeded".into(),
            stage: Some(Stage::Done),
            by: "ann".into(),
            began: 1_800_000_000_000,
            ended: 1_800_000_009_000,
            commit: "1a2b3c4d5e6f".into(),
            disks: vec![disk],
            stops: vec!["Service/shop".into(), "Postgres/db".into()],
            without: vec!["Volume/photos".into()],
            killed: vec![],
            why: String::new(),
        };
        assert_eq!(
            list(&[c.clone()], &Paint(false)),
            "seeded in /test/shop: complete\n  by ann at 2027-01-15 08:00:00, commit 1a2b3c4d\n  Volume/uploads on m1, 5.0 GiB\n  without Volume/photos\n"
        );
        assert!(
            planned(&c)
                .contains("in this order, and start again: Service/shop, Postgres/db\nNothing was changed")
        );
        (c.stage, c.why) = (Some(Stage::GivenUp), "m1 is silent".into());
        c.killed = vec!["Service/shop".into()];
        let t = list(&[c], &Paint(false));
        assert!(
            t.contains("of no use: m1 is silent") && t.contains("as after a power cut: Service/shop"),
            "{t}"
        );
        assert!(t.ends_with("next: kermanich env drop seeded --namespace /test/shop\n"), "{t}");
        assert_eq!(list(&[], &Paint(false)), "no captures\n");
    }
}
