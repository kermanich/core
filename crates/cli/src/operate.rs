//! Operations, claims, rollouts and workflow runs.
use crate::{
    Named, Out, SHORT, ask,
    show::{clean, time},
    unexpected, usage,
};
use clap::ValueEnum;
use kermanich_proto::{
    Fault,
    change::{ClaimKind, Phase, RolloutOrder, RunView},
    client::{Operation, Reply, Request},
};

#[derive(clap::Args)]
pub struct Claim {
    #[arg(value_enum)]
    kind: Kind,
    #[command(flatten)]
    object: Named,
    /// For `scale`: at least this many copies.
    #[arg(long, default_value_t = 0)]
    copies: u32,
    /// Such as 2h. Default: 24h, at most 7d.
    #[arg(long = "for")]
    time: Option<String>,
    #[arg(long, default_value = "")]
    reason: String,
}
#[derive(Clone, Copy, ValueEnum)]
enum Kind {
    /// A rollout or run stays at its step.
    Pause,
    /// No new version and no other planned change.
    Freeze,
    /// Nothing of it is deleted.
    Hold,
    /// At least this many copies.
    Scale,
}
#[derive(clap::Subcommand)]
pub enum RolloutCommand {
    /// Back to the version before, now.
    Back(Why),
    /// Try a rejected version again.
    Retry(Why),
    /// Go on although the numbers are missing or bad.
    Skip(Why),
}
#[derive(clap::Args)]
pub struct Why {
    #[command(flatten)]
    object: Named,
    #[arg(long, default_value = "")]
    reason: String,
}
#[derive(clap::Subcommand)]
pub enum WorkflowCommand {
    /// Start a run: kermanich workflow run Workflow/release --set version=1.2, or of a Promotion
    Run {
        #[command(flatten)]
        object: Named,
        #[arg(long = "set", value_name = "KEY=VALUE")]
        set: Vec<String>,
    },
    /// Runs of one Workflow or Promotion, or of all.
    Runs {
        object: Option<String>,
        #[arg(short, long, env = "KERMANICH_NAMESPACE")]
        namespace: Option<String>,
    },
}

pub async fn claim(c: Claim) -> Out {
    let (namespace, label) = c.object.find().await?;
    let for_ms = match &c.time {
        None => 0,
        Some(t) => kermanich_model::units::duration(t)
            .ok_or_else(|| usage(format!("--for {t}: write a time such as 2h")))?,
    };
    let kind = match c.kind {
        Kind::Pause => ClaimKind::Pause,
        Kind::Freeze => ClaimKind::Freeze,
        Kind::Hold => ClaimKind::Hold,
        Kind::Scale if c.copies == 0 => return Err(usage("`scale` needs --copies")),
        Kind::Scale => ClaimKind::Scale,
    };
    done(Request::Claim { namespace, label, kind, value: c.copies, for_ms, reason: c.reason }).await
}
pub async fn rollout(c: RolloutCommand) -> Out {
    let (order, w) = match c {
        RolloutCommand::Back(w) => (RolloutOrder::Back, w),
        RolloutCommand::Retry(w) => (RolloutOrder::Retry, w),
        RolloutCommand::Skip(w) => (RolloutOrder::Skip, w),
    };
    let (namespace, label) = w.object.find().await?;
    done(Request::Rollout { namespace, label, order, reason: w.reason }).await
}
pub async fn workflow(c: WorkflowCommand, json: bool) -> Out {
    match c {
        WorkflowCommand::Run { object, set } => {
            let (namespace, label) = object.find().await?;
            let name = if label.starts_with("Promotion/") {
                label
            } else if let Some(name) = label.strip_prefix("Workflow/") {
                name.to_owned()
            } else {
                return Err(usage(format!("{label} is neither a Workflow nor a Promotion")));
            };
            let mut inputs = vec![];
            for s in &set {
                let (k, v) = s.split_once('=').ok_or_else(|| usage(format!("--set {s}: write key=value")))?;
                inputs.push((k.to_owned(), v.to_owned()));
            }
            done(Request::StartWorkflow { namespace, name, inputs }).await
        }
        WorkflowCommand::Runs { object, namespace } => {
            let of = match object {
                Some(object) => Some(Named { object, namespace }.find().await?),
                None => None,
            };
            match ask(Request::WorkflowRuns { of }, SHORT).await? {
                Reply::WorkflowRuns(l) if json => Ok((format!("{:#}\n", serde_json::json!(l)), 0)),
                Reply::WorkflowRuns(l) => Ok((l.iter().map(run).collect(), 0)),
                _ => Err(unexpected()),
            }
        }
    }
}
async fn done(q: Request) -> Out {
    match ask(q, SHORT).await? {
        Reply::Done(t) => Ok((clean(&t) + "\n", 0)),
        _ => Err(unexpected()),
    }
}
fn phase(p: Phase) -> &'static str {
    match p {
        Phase::Planned => "planned",
        Phase::WaitsForPerson => "waits for a person",
        Phase::Running => "running",
        Phase::Done => "done",
        Phase::Failed => "failed",
        Phase::Unknown => "nobody knows",
        Phase::Cancelled => "cancelled",
    }
}
fn run(r: &RunView) -> String {
    let mut t = format!("{}  {}  {}  {}", clean(&r.id), clean(&r.object), phase(r.phase), time(r.started));
    if !r.home.is_empty() {
        t += &format!("  decided by {}", clean(&r.home));
    }
    t += "\n";
    if !r.text.is_empty() {
        t += &format!("  {}\n", clean(&r.text));
    }
    if !r.waits_for.is_empty() {
        t += &format!("  no answer from {}\n", clean(&r.waits_for.join(", ")));
    }
    for s in &r.steps {
        let more = if s.text.is_empty() { String::new() } else { format!(": {}", clean(&s.text)) };
        t += &format!("  {}  {}{more}\n", clean(&s.id), phase(s.phase));
    }
    t
}

pub async fn operations(id: Option<String>, all: bool, json: bool) -> Out {
    let l = match id {
        Some(id) => match ask(Request::Operation { id }, SHORT).await? {
            Reply::Operation(o) => vec![*o],
            _ => return Err(unexpected()),
        },
        None => match ask(Request::Operations { all }, SHORT).await? {
            Reply::Operations(l) => l,
            _ => return Err(unexpected()),
        },
    };
    let as_json = |o: &Operation| {
        serde_json::json!({"id": o.id, "object": o.object, "step": o.step, "state": o.state,
            "loses": o.loses, "by": o.details.asked.by, "reason": o.details.asked.reason,
            "created": o.details.created, "ended": o.details.ended, "expires": o.details.expires,
            "result": o.details.result, "signedBy": o.details.signed_by})
    };
    if json {
        return Ok((format!("{:#}\n", l.iter().map(as_json).collect::<serde_json::Value>()), 0));
    }
    let one = |o: &Operation| {
        let d = &o.details;
        let mut t =
            format!("{}  {}  {}  {}", clean(&o.id), clean(&o.object), clean(&o.step), clean(&o.state));
        t += &format!("  {} by {}\n", time(d.created), clean(&d.asked.by));
        for x in [&d.asked.reason, &d.result].into_iter().filter(|x| !x.is_empty()) {
            t += &format!("  {}\n", clean(x));
        }
        if let Some(e) = d.expires.filter(|_| d.ended == 0) {
            t += &format!("  until {}\n", time(e));
        }
        if !d.signed_by.is_empty() {
            t += &format!("  signed by {}\n", clean(&d.signed_by.join(", ")));
        }
        t
    };
    Ok((l.iter().map(one).collect(), 0))
}
pub async fn cancel(id: String) -> Result<(String, u8), Fault> {
    done(Request::Cancel { id }).await
}
