//! Tells people when something needs them: a small set of rules that is always on, own rules of kind
//! `Alert`, and few messages to the receivers in `Telemetry`.
//!
//! Prior art: Prometheus `032e10b20723`, `rules/alerting.go` (a finding is pending for a time, fires, and is
//! kept for a time after it was last seen), and Alertmanager `448acfea2e7a`, `notify/notify.go` and `dispatch/`
//! (group wait, group interval, repeat, a log of what was told, so that a second instance is silent). The
//! waiting times of the rules are those of kubernetes-mixin `0203361ce21e`. Different:
//! - There is one group: an installation has few alerts, and somebody who gets five messages reads none.
//! - What was told is in the store of the core, written before and after a message by the one that leads.
//!   So two members never tell the same, with one exception that nobody can close: a member that dies between
//!   sending and writing it down. The next one sends the message again with the same ID.
//! - A message has names, codes, numbers and our own words. What a program, a cloud or a mail server said is
//!   not in it, because nobody knows what stands there. `kermanich why` shows it to those who may see it.
use crate::{
    builtin::{Context, is_workload, secret, service::millionths},
    db::{CopyRow, Db, OpKind, OpRow, Row, Tx, View},
    nodes::{MachineRow, NodeState},
    refs,
    rollout::RolloutRow,
    traffic, upkeep,
    why::duration,
    world::sleep_ms,
};
use kermanich_model::{Answer, Condition, Id, Object, State, Value, units};
use kermanich_proto::{
    BoxFuture, Fault,
    client::Request,
    cluster::{AlertView, AlertsView, ClusterReply, ClusterRequest, Grade, QuietView, ReceiverView},
    disk::NEARLY_FULL,
    health::{self, Judgement, Measure, Question},
    secrets::{self, Hidden},
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex},
};

const SECOND: u64 = 1_000;
const MINUTE: u64 = 60 * SECOND;
const HOUR: u64 = 60 * MINUTE;
const EVERY: u64 = 15 * SECOND;
/// A finding that was away for less than this goes on, so that something that falls and stands up again is
/// told once.
const GONE: u64 = 5 * MINUTE;
/// Before a message, for more that belongs to it.
const GROUP: u64 = 30 * SECOND;
/// Between two messages to one receiver.
const APART: u64 = 5 * MINUTE;
const REPEAT: u64 = 24 * HOUR;
/// An end that cannot be told is forgotten after this.
const STALE: u64 = 24 * HOUR;
/// More at once are one thing that went wrong, and nobody reads them one by one.
const MOST: usize = 500;
const SHOWN: usize = 20;
/// The key of everything in `quiet_alerts`.
const ALL: &str = "*";

// ---- rows ----

/// One alert that somebody is told about, or whose end is not told yet.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AlertRow {
    #[serde(skip)]
    pub rev: u64,
    /// `ready:/shop/Service/orders`
    pub name: String,
    pub text: String,
    pub next: String,
    pub urgent: bool,
    pub since: u64,
    pub fired: u64,
    /// 0: it goes on.
    pub ended: u64,
    /// Only this machine can say that it is over.
    pub machine: String,
}
/// What one receiver knows.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ReceiverRow {
    #[serde(skip)]
    pub rev: u64,
    pub name: String,
    /// By alert: when it was told last.
    pub told: BTreeMap<String, u64>,
    /// The message that is on its way, or that may have arrived.
    pub sending: String,
    pub last: u64,
    /// Since when it does not work, and why.
    pub wrong: Option<(u64, String)>,
}
/// A person wants to hear nothing of it for a time.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct QuietRow {
    #[serde(skip)]
    pub rev: u64,
    pub alert: String,
    pub until: u64,
    pub by: String,
    pub reason: String,
}
macro_rules! rows {
    ($($t:ty, $table:expr, $key:ident;)*) => {$(
        impl Row for $t {
            const TABLE: &'static str = $table;
            fn key(&self) -> String {
                self.$key.clone()
            }
            fn rev(&mut self) -> &mut u64 {
                &mut self.rev
            }
        }
    )*};
}
rows! {
    AlertRow, "alerts", name;
    ReceiverRow, "alert_receivers", name;
    QuietRow, "alert_quiet", alert;
}

// ---- what Telemetry says ----

#[derive(Clone, Debug, PartialEq)]
pub enum Way {
    Webhook {
        address: String,
        slack: bool,
    },
    Mail {
        server: String,
        from: String,
        to: Vec<String>,
        login: Option<String>,
    },
    /// Only called, with nothing in it.
    Alive {
        address: String,
    },
}
#[derive(Clone, Debug, PartialEq)]
pub struct Receiver {
    pub name: String,
    pub way: Way,
}
#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub to: Vec<Receiver>,
    pub repeat: u64,
    /// Minutes of the day, and where.
    pub quiet: Option<(i64, i64, String)>,
    pub off: Vec<String>,
    pub alive: Option<(Receiver, u64)>,
}
impl Default for Settings {
    fn default() -> Settings {
        Settings { to: vec![], repeat: REPEAT, quiet: None, off: vec![], alive: None }
    }
}
fn minutes(t: &str) -> Option<i64> {
    let (h, m) = t.split_once(':')?;
    let two =
        |s: &str| (s.len() == 2 && s.bytes().all(|b| b.is_ascii_digit())).then(|| s.parse::<i64>().ok())?;
    let (h, m) = (two(h)?, two(m)?);
    (h < 24 && m < 60).then_some(h * 60 + m)
}
/// What is wrong, with its path.
pub fn settings(spec: &Value) -> Result<Settings, (String, String)> {
    let mut out = Settings::default();
    let Some(a) = spec.get("alerts") else { return Ok(out) };
    let text = |v: &Value, k: &str| v.get(k).and_then(Value::as_text).map(str::to_owned);
    let wrong = |path: String, what: &str| Err((format!("spec.alerts.{path}"), what.to_owned()));
    for (i, r) in a.get("to").and_then(Value::as_list).unwrap_or_default().iter().enumerate() {
        let name = text(r, "name").unwrap_or_default();
        let odd = |c: char| !(c.is_ascii_alphanumeric() || "-_.".contains(c));
        if name.is_empty() || name.contains(odd) || name == "alive" {
            return wrong(
                format!("to.{i}.name"),
                "is made of letters, digits, `-`, `_` and `.`, and is not `alive`",
            );
        }
        if out.to.iter().any(|x| x.name == name) {
            return wrong(format!("to.{i}.name"), "is there twice");
        }
        let way = match (r.get("webhook"), r.get("mail")) {
            (Some(w), None) => Way::Webhook {
                address: text(w, "address").unwrap_or_default(),
                slack: text(w, "format").as_deref() == Some("slack"),
            },
            (None, Some(m)) => {
                let server = text(m, "server").unwrap_or_default();
                if kermanich_github::mail::server(&server).is_none() {
                    return wrong(format!("to.{i}.mail.server"), "is written as smtp.example.com:587");
                }
                let from = text(m, "from").unwrap_or_default();
                let to: Vec<String> = m
                    .get("to")
                    .and_then(Value::as_list)
                    .unwrap_or_default()
                    .iter()
                    .filter_map(|t| t.as_text().map(str::to_owned))
                    .collect();
                if kermanich_github::mail::address(&from).is_none() {
                    return wrong(format!("to.{i}.mail.from"), "is no address such as kermanich@example.com");
                }
                if to.is_empty()
                    || to.len() > 20
                    || to.iter().any(|t| kermanich_github::mail::address(t).is_none())
                {
                    return wrong(
                        format!("to.{i}.mail.to"),
                        "needs 1 to 20 addresses such as ann@example.com",
                    );
                }
                Way::Mail { server, from, to, login: text(m, "login") }
            }
            _ => return wrong(format!("to.{i}"), "needs either `webhook` or `mail`"),
        };
        out.to.push(Receiver { name, way });
    }
    if out.to.len() > 10 {
        return wrong("to".into(), "has more than 10 places");
    }
    let time = |v: &Value, k: &str| text(v, k).and_then(|t| units::duration(&t));
    if let Some(r) = time(a, "repeat") {
        if r < HOUR {
            return wrong("repeat".into(), "is at least 1h");
        }
        out.repeat = r;
    }
    if let Some(q) = a.get("quiet") {
        let at = |k: &str| {
            text(q, k)
                .and_then(|t| minutes(&t))
                .ok_or_else(|| (format!("spec.alerts.quiet.{k}"), "is a time such as 22:00".to_owned()))
        };
        let (from, until) = (at("from")?, at("until")?);
        let zone = text(q, "zone").unwrap_or_else(|| "UTC".into());
        if jiff::tz::TimeZone::get(&zone).is_err() {
            return wrong("quiet.zone".into(), "is no time zone such as Europe/Berlin");
        }
        if from == until {
            return wrong("quiet".into(), "would never end");
        }
        out.quiet = Some((from, until, zone));
    }
    for o in a.get("off").and_then(Value::as_list).unwrap_or_default() {
        out.off.extend(o.as_text().map(str::to_owned));
    }
    if let Some(l) = a.get("alive") {
        let every = time(l, "every").unwrap_or(MINUTE);
        if !(30 * SECOND..=HOUR).contains(&every) {
            return wrong("alive.every".into(), "is from 30s to 1h");
        }
        let way = Way::Alive { address: text(l, "address").unwrap_or_default() };
        out.alive = Some((Receiver { name: "alive".into(), way }, every));
    }
    Ok(out)
}
/// What a `Telemetry` or an `Alert` says that cannot work.
pub fn check(o: &Object, find: &dyn Fn(&str) -> Option<Object>) -> Vec<(String, String)> {
    let mut bad = vec![];
    if o.kind == "Alert" {
        if let Err(e) = own(&o.spec) {
            bad.push(e);
        }
        let about = o.spec.get("about").and_then(Value::as_text).unwrap_or_default();
        if find(about).is_some_and(|s| !traffic::ports(&s).iter().any(|p| p.3 == "http" || p.3 == "grpc")) {
            bad.push((
                "spec.about".into(),
                format!("names {about}, which has no port whose requests are counted"),
            ));
        }
        return bad;
    }
    bad.extend(settings(&o.spec).err());
    for (path, label) in refs::uses(&o.kind, &o.spec) {
        let Some(s) = find(&label).filter(|s| s.kind == "Secret") else { continue };
        if !crate::compile::may(&s, &o.label(), "read") {
            bad.push((
                path.clone(),
                format!("needs {label}, which does not list {} in its `access`", o.label()),
            ));
        }
        let wanted: &[&str] = if path.ends_with(".login") { &["username", "password"] } else { &["url"] };
        // Only what a person brings can be an address or a login.
        let keys = s.spec.get("source.import.keys").and_then(Value::as_list).unwrap_or_default();
        if !wanted.iter().all(|w| keys.iter().any(|k| k.as_text() == Some(w))) {
            let w = wanted.join("` and `");
            bad.push((path, format!("needs {label} with `import` and the keys `{w}`")));
        }
    }
    bad
}
struct Own {
    measure: Measure,
    limit: u64,
    window: u64,
    after: u64,
    least: u64,
}
fn own(spec: &Value) -> Result<Own, (String, String)> {
    let wrong = |path: &str, what: &str| Err((format!("spec.{path}"), what.to_owned()));
    let time = |k: &str| spec.get(k).and_then(Value::as_text).and_then(units::duration);
    let share = spec.get("check.errorRate.max").and_then(Value::as_text);
    let (measure, limit) = match (share, time("check.time.max")) {
        (Some(s), None) => match millionths(s) {
            Some(m) => (Measure::Errors, m),
            None => return wrong("check.errorRate.max", "is no share such as 1% or 0.1%"),
        },
        (None, Some(t)) => (Measure::Time, t),
        _ => return wrong("check", "needs exactly one of `errorRate` and `time`"),
    };
    let window = time("window").unwrap_or(5 * MINUTE);
    if !(MINUTE..=15 * MINUTE).contains(&window) {
        return wrong("window", "is from 1m to 15m");
    }
    let least = spec.get("minRequests").and_then(Value::as_int).unwrap_or(20).max(1) as u64;
    Ok(Own { measure, limit, window, after: time("for").unwrap_or(5 * MINUTE), least })
}

// ---- what is wrong now ----

#[derive(Clone, Debug, PartialEq)]
struct Finding {
    name: String,
    text: String,
    next: String,
    urgent: bool,
    /// As far as the store knows. The memory may know it for longer.
    since: u64,
    /// So long nobody is told.
    after: u64,
    machine: String,
}
/// Which page of the docs is about which alert. `*` stands for names. The first one that fits counts.
/// A test looks for the pages, and every finding in every test has to be in here.
pub(crate) const PAGES: [(&str, &str); 35] = [
    ("machine:*/keys", "machine-keys"),
    ("machine:*/power", "machine-power"),
    ("machine:*/core", "machine-core"),
    ("machine:*", "machine-lost"),
    ("question:*", "question"),
    ("ready:*", "not-ready"),
    ("address:*/router", "address-router"),
    ("address:*/mute", "address-mute"),
    ("address:*/twice", "address-twice"),
    ("address:*/stranger", "address-stranger"),
    ("address:*", "address-nowhere"),
    ("backup:store", "backup"),
    ("volume:*/taken", "volume-taken"),
    ("volume-backup:*/behind", "volume-backup-behind"),
    ("volume-backup:*", "volume-backup-unproven"),
    ("backup:*/*/data", "backup-data"),
    ("backup:*/*/test", "backup-test"),
    ("full:*/volumes", "volumes-full"),
    ("full:*/disk", "disk-full"),
    ("hardware:*/memory/*", "memory"),
    ("hardware:*/heat/*", "heat"),
    ("hardware:*/disk-*/silent", "disk-silent"),
    ("hardware:*/disk-*/*", "disk-failing"),
    ("hardware:*/port-*/down", "port-down"),
    ("renewal:*", "renewal"),
    ("certificate:*", "certificate"),
    ("updates:stopped", "updates-stopped"),
    ("updates:*/skipped", "updates-skipped"),
    ("updates:*/old", "updates-old"),
    ("updates:*/alone", "updates-alone"),
    ("ups:*/battery", "ups-battery"),
    ("ups:*/silent", "ups-silent"),
    ("receiver:*", "receiver"),
    // An own rule may be called `blind` itself.
    ("alert:*/Alert/*/blind", "own-rule-blind"),
    ("alert:*/Alert/*", "own-rule"),
];
pub(crate) fn page_of(alert: &str) -> &'static str {
    let fits = |form: &str| {
        let mut parts = form.split('*');
        let Some(mut rest) = alert.strip_prefix(parts.next().unwrap_or_default()) else { return false };
        let parts: Vec<&str> = parts.collect();
        let Some((last, between)) = parts.split_last() else { return rest.is_empty() };
        for p in between {
            let Some(at) = rest.find(p) else { return false };
            rest = &rest[at + p.len()..];
        }
        rest.len() >= last.len() && rest.ends_with(last)
    };
    PAGES.iter().find(|p| fits(p.0)).map_or("index", |p| p.1)
}
/// Address of the page about this alert.
pub fn docs(alert: &str) -> String {
    kermanich_proto::version::docs(&format!("alerts/{}", page_of(alert)))
}
/// A member of the store that has not answered for so many milliseconds.
pub type Silent = (String, u64);

/// What is wrong with the backup of one object, from the status that its engine wrote: `backup` with the word
/// `good`, `behind`, `never` or `not known`, and `backupTest` with `good`, `failed`, `never` or `not known`.
/// An object without these has no backup, and its plan said so.
pub(crate) fn backup_of(status: &Value, created: u64, now: u64) -> Vec<(&'static str, String, u64, u64)> {
    const DAY: u64 = 24 * HOUR;
    let text = |k: &str| status.get(k).and_then(Value::as_text);
    let mut out = vec![];
    let why = text("backup.trouble").map(|t| format!(". {t}")).unwrap_or_default();
    match text("backup.word") {
        None | Some("good") => {}
        Some("behind") => {
            out.push(("data", format!("the backup is behind{why}"), now, 10 * MINUTE));
        }
        Some("never") => {
            // A new key begins a new folder, and that has its hour too.
            let since = status.get("backup.since").and_then(Value::as_int);
            let since = since.and_then(|t| u64::try_from(t).ok()).unwrap_or(created).max(created);
            out.push(("data", format!("there is no backup yet{why}"), since, HOUR));
        }
        // Also a word that only a newer engine knows.
        Some(_) => out.push(("data", format!("nobody knows how the backup is{why}"), now, 30 * MINUTE)),
    }
    let good = status.get("backupTest.lastGood").and_then(Value::as_int).and_then(|t| u64::try_from(t).ok());
    let since = good.unwrap_or(created);
    match text("backupTest.word") {
        None => {}
        Some("failed") => {
            let why = text("backupTest.text").unwrap_or_default();
            out.push(("test", format!("the backup did not pass its test. {why}"), now, 0));
        }
        Some(_) if now.saturating_sub(since) > 14 * DAY => {
            out.push(("test", "the backup was not tested for 14 days".into(), since, 0));
        }
        Some(_) => {}
    }
    out
}

/// Reads only, and changes nothing.
fn look(c: &Context, v: &View, s: &Settings, silent: &[Silent], full: &BTreeSet<String>) -> Vec<Finding> {
    let now = c.db.world.now();
    let on = |rule: &str| !s.off.iter().any(|o| o == rule);
    let mut out: Vec<Finding> = vec![];
    let mut add = |name: String, text: String, next: String, urgent, since, after| {
        out.push(Finding { name, text, next, urgent, since, after, machine: String::new() });
    };
    let machines = v.rows::<MachineRow>("");
    // Lost, and nobody meant it: a machine that is drained is being worked on.
    let away: Vec<&MachineRow> = machines
        .iter()
        .filter(|m| m.state != NodeState::Ready && !m.gone())
        .filter(|m| m.drain.as_ref().is_none_or(|d| d.until <= now))
        .collect();
    let named = |m: &MachineRow| v.row::<crate::db::NodeRow>(m.node.as_str()).is_some();
    if on("machine") {
        for m in away.iter().filter(|m| named(m)) {
            let lost = m.state == NodeState::Lost;
            let off = m.dead.is_some();
            let how = match lost {
                _ if off => "was lost, and the core has switched it off",
                true => "is lost",
                false => "does not answer",
            };
            add(
                format!("machine:{}", m.name),
                format!("the machine {} {how}", m.name),
                match off {
                    true => format!("find out why, then kermanich node power on {}", m.name),
                    false => "kermanich node list, and look at the machine itself".into(),
                },
                true,
                m.since,
                if lost { MINUTE } else { 5 * MINUTE },
            );
        }
        for m in machines.iter().filter(|m| m.barred()) {
            add(
                format!("machine:{}", m.name),
                format!(
                    "the machine {} still runs, although it counted as off. Others may do its work",
                    m.name
                ),
                "start the machine again, and find out who said that it was off".into(),
                true,
                m.since,
                0,
            );
        }
        for m in machines.iter().filter(|m| m.state == NodeState::Ready && !m.barred()) {
            let Some(l) = &m.locked else { continue };
            add(
                format!("machine:{}/keys", m.name),
                format!(
                    "the keys of the machine {} do not open. It gets nothing new, and what runs there has no new \
                     secrets or certificates and may not reach other machines",
                    m.name
                ),
                "kermanich node list says why. It ends by itself when they open".into(),
                true,
                l.since,
                MINUTE,
            );
        }
        for r in v.rows::<crate::power::PowerRow>("") {
            let m = machines.iter().find(|m| m.node == r.node);
            if let (Some((since, _)), Some(m)) = (&r.wrong, m) {
                add(
                    format!("machine:{}/power", m.name),
                    format!("the core could not switch {} off: its controller does not work", m.name),
                    "kermanich node power list".into(),
                    false,
                    *since,
                    HOUR,
                );
            }
        }
        for (name, ms) in silent.iter().filter(|(n, _)| !away.iter().any(|m| m.name == *n)) {
            add(
                format!("machine:{name}/core"),
                format!(
                    "the core on {name} does not answer. The others go on as long as most of them are there"
                ),
                "kermanich member list, and `systemctl status kermanich-core` there".into(),
                true,
                now.saturating_sub(*ms),
                5 * MINUTE,
            );
        }
    }
    let ops: Vec<OpRow> = v.rows::<OpRow>("");
    let waits =
        |o: &&OpRow| matches!(o.kind, OpKind::Permit { at: None } | OpKind::Question { answer: None, .. });
    let asked: BTreeMap<&Id, &OpRow> = ops.iter().filter(waits).map(|o| (&o.object, o)).collect();
    let place = |o: &Object| format!("{}/{}", v.path(&o.namespace).trim_end_matches('/'), o.label());
    if on("question") {
        for op in ops.iter().filter(waits) {
            if op.step == crate::power::STEP {
                add(
                    format!("question:{}#{}", op.label, op.id),
                    format!("{} is lost, and programs wait until somebody lets it be switched off", op.label),
                    format!("kermanich approve {}", op.id),
                    true,
                    op.created,
                    0,
                );
            }
            let Some(o) = v.object(&op.object) else { continue };
            let word = if matches!(op.kind, OpKind::Question { .. }) { "answer" } else { "approve" };
            add(
                format!("question:{}#{}", place(&o), op.id),
                format!("{} waits for a person: {}", place(&o), code(&op.step)),
                format!("kermanich {word} {}", op.id),
                false,
                op.created,
                30 * MINUTE,
            );
        }
    }
    if on("ready") {
        let gone: BTreeSet<&Id> = away.iter().map(|m| &m.node).collect();
        let hit: BTreeSet<Id> = match gone.is_empty() {
            true => BTreeSet::new(),
            false => {
                let there = |r: &CopyRow| gone.contains(&r.node) && !r.is_over();
                v.rows::<CopyRow>("").into_iter().filter(there).map(|r| r.workload).collect()
            }
        };
        let bad = |c: &Condition| {
            c.answer != Answer::Yes && c.reason != "Waiting" && !c.text.starts_with("waits for")
        };
        let all: Vec<Object> = v
            .objects()
            .filter(|o| o.state == State::Wanted && o.condition("Ready").is_some_and(bad))
            .collect();
        let ids: BTreeSet<&Id> = all.iter().map(|o| &o.id).collect();
        // A test may break its environment, and an unfit one is thrown away. If that goes on, the pool says so.
        let envs = v.rows::<crate::pool::EnvRow>("").into_iter().filter(|e| !e.kept);
        let trials: BTreeSet<Id> = envs.flat_map(|e| e.namespaces().into_iter().chain([e.id])).collect();
        for o in &all {
            if trials.contains(&o.namespace) || trials.contains(&o.id) {
                continue;
            }
            // The program seems well meanwhile, and what it writes is lost.
            if let Some(c) = o.condition("Ready").filter(|c| c.reason == crate::builtin::ceph::TAKEN_CODE) {
                add(
                    format!("volume:{}/taken", place(o)),
                    format!(
                        "another machine took the disk of {}, and a program still runs with it",
                        place(o)
                    ),
                    format!("kermanich why {} -n {}", o.label(), v.path(&o.namespace)),
                    true,
                    c.since,
                    MINUTE,
                );
                continue;
            }
            // The one above says it, the machine says it, or the question does.
            if o.owner.as_ref().is_some_and(|x| ids.contains(x))
                || hit.contains(&o.id)
                || asked.contains_key(&o.id)
            {
                continue;
            }
            let Some(c) = o.condition("Ready") else { continue };
            // A cloud needs its time for a database.
            let own = is_workload(&o.kind) || kermanich_types::all().contains_key(&o.kind);
            add(
                format!("ready:{}", place(o)),
                format!("{} is not ready ({})", place(o), code(&c.reason)),
                format!("kermanich why {} -n {}", o.label(), v.path(&o.namespace)),
                true,
                c.since,
                if own { 15 * MINUTE } else { HOUR },
            );
        }
    }
    if on("address") {
        let all = crate::builtin::moving::spots(c);
        // Before the first route no proxy runs, and nobody calls.
        let routes = v.of_kind("Route").iter().any(|r| r.state != State::Retiring);
        for (name, text, next) in crate::builtin::moving::trouble(if routes { &all } else { &[] }) {
            add(name, text, next, true, now, MINUTE);
        }
    }
    if on("certificate") {
        let public = crate::builtin::certificate::late(v, now);
        for (o, text, urgent) in public.into_iter().chain(crate::builtin::own::overdue(v, now)) {
            let next = format!("kermanich why {} -n {}", o.label(), v.path(&o.namespace));
            let text = format!("the certificate of {} {text}", place(&o));
            add(format!("certificate:{}", place(&o)), text, next, urgent, now, 0);
        }
    }
    if on("backup") {
        let (last, changed) = crate::backup::last(v);
        let first = || v.of_kind("Telemetry").iter().map(|t| t.created).min().unwrap_or(now);
        let (since, late, text) = match last {
            Some(b) => {
                let age = now.saturating_sub(b.time);
                let late = changed && age > crate::backup::LATE_MS || age > 26 * HOUR;
                (b.time, late, format!("the last backup is {} old", duration(age)))
            }
            // Whoever wants messages and has no backup for a day has forgotten it.
            None => (first(), now.saturating_sub(first()) > 26 * HOUR, "there is no backup at all".into()),
        };
        if late {
            let next = "journalctl -u kermanich-backup on the member that leads, and kermanich backup".into();
            add("backup:store".into(), text, next, false, since, 0);
        }
        for (name, text, volume, since) in crate::histories::troubles(v, now) {
            let next =
                v.object(&volume).map(|o| format!("kermanich get {} -n {}", o.label(), v.path(&o.namespace)));
            let urgent = name.ends_with("/test") && text.contains("does not come back");
            add(format!("volume-backup:{name}"), text, next.unwrap_or_default(), urgent, since, 0);
        }
        for o in v.objects().filter(|o| o.state == State::Wanted) {
            for (what, text, since, after) in backup_of(&o.status, o.created, now) {
                let next = format!("kermanich get {} -n {} -o yaml", o.label(), v.path(&o.namespace));
                let text = format!("{}: {text}", place(&o));
                add(format!("backup:{}/{what}", place(&o)), text, next, what == "data", since, after);
            }
        }
    }
    let live = c.nodes.each(|id, l| (id.clone(), l.name.clone(), l.pulse.clone()));
    if on("power") {
        let said =
            live.iter().filter_map(|(_, name, p)| Some((name.as_str(), p.care.as_ref()?.power.as_ref()?)));
        for (name, text, next, urgent, after) in upkeep::power::findings(said) {
            add(name, text, next, urgent, now, after);
        }
    }
    if on("updates") {
        let said = live.iter().map(|(_, name, p)| (name.clone(), (p.care.clone(), p.clock))).collect();
        for (name, text, next, urgent) in upkeep::updates::findings(v, &said) {
            add(name, text, next, urgent, now, 0);
        }
    }
    let mut from = |machine: &str, name: String, text: String, next: String, urgent, after| {
        let machine = machine.to_owned();
        out.push(Finding { name, text, next, urgent, since: now, after, machine });
    };
    for (id, name, p) in &live {
        if on("full") {
            // Once it was told, it ends only when there is some room again, not at 79 %.
            let mut say = |key: String, what: &str, used: u64, limit: u64, then: &str| {
                if used >= limit - if full.contains(&key) { 5 } else { 0 } {
                    let text = format!("{what} of {name} is {used} % full. {then}");
                    from(name, key, text, "make room, or add a disk".into(), used >= 95, 2 * MINUTE);
                }
            };
            if let Some(p) = &p.pool {
                let mut then = "At 100 % every volume there fails".to_owned();
                if let Some(held) = p.held.filter(|h| *h > 0) {
                    let held = crate::why::room(held);
                    then += &format!(". Snapshots hold {held} that no volume has any more, until they go");
                }
                if let Some(useless) = crate::capture::useless(v, id) {
                    then += &format!(". Here {useless}");
                }
                say(
                    format!("full:{name}/volumes"),
                    "the disk for volumes",
                    p.used.into(),
                    NEARLY_FULL.into(),
                    &then,
                );
            }
            if let Some(free) = (p.disk_free.min(p.disk_size) * 100).checked_div(p.disk_size) {
                let used = 100 - free;
                // Images that nobody uses are removed long before.
                say(
                    format!("full:{name}/disk"),
                    "the disk",
                    used,
                    90,
                    "When it is full, no copy starts there",
                );
            }
        }
        if on("hardware")
            && let Some(care) = &p.care
        {
            let of = |t: &str| format!("hardware:{name}/{t}");
            let all = upkeep::hardware::troubles(care, p.clock);
            for t in all.iter().filter(|t| t.grade != Grade::Unknown) {
                let text = format!("{name}: {}", t.text);
                from(name, of(&t.name), text, t.next.into(), t.grade == Grade::Serious, t.after);
            }
            // What nobody can read any more is not repaired.
            for t in all.iter().filter(|t| t.grade == Grade::Unknown) {
                let hidden = |n: &&String| n.strip_prefix(&of("")).is_some_and(|n| t.hides(n));
                for n in full.iter().filter(hidden) {
                    from(name, n.clone(), "it cannot be read any more".into(), String::new(), false, 0);
                }
            }
        }
        if on("renewal") {
            for l in &p.late {
                let Some(o) = v.copy(&l.copy).and_then(|c| v.object(&c.workload)) else { continue };
                let left = l.until.saturating_sub(now);
                let what = if l.what == "certificate" {
                    "certificate".to_owned()
                } else {
                    format!("token {}", l.what)
                };
                from(
                    name,
                    format!("renewal:{}/{}", place(&o), l.what),
                    format!(
                        "the {what} of {} is not renewed. The old one works for {} more",
                        place(&o),
                        duration(left)
                    ),
                    "kermanich doctor on the members of the core".into(),
                    true,
                    10 * MINUTE,
                );
            }
        }
    }
    for a in v.of_kind("Alert").iter().filter(|a| a.state == State::Wanted) {
        // Without a machine there are also no numbers from it, and the machine is told already.
        out.extend(
            own_finding(c, v, a, now, &place(a))
                .filter(|f| away.is_empty() || f.name != format!("alert:{}/blind", place(a))),
        );
    }
    // Several copies of one service on several machines are one finding.
    let mut names = BTreeSet::new();
    out.retain(|f| names.insert(f.name.clone()));
    out
}
/// Steps and reasons are written by us, and still nothing but a word may come through.
fn code(reason: &str) -> &str {
    let good = |c: char| c.is_ascii_alphanumeric() || "-_.".contains(c);
    if !reason.is_empty() && reason.len() <= 60 && reason.chars().all(good) {
        reason
    } else {
        "no reason given"
    }
}
fn own_finding(c: &Context, v: &View, a: &Object, now: u64, place: &str) -> Option<Finding> {
    let r = own(&a.spec).ok()?;
    let about = a.spec.get("about").and_then(Value::as_text)?;
    let s = v.named(&a.namespace, about)?;
    let row = v.row::<RolloutRow>(s.id.as_str())?;
    let versions: BTreeSet<String> = row
        .stable
        .iter()
        .map(|k| k.version.clone())
        .chain(row.run.iter().map(|r| r.to.version.clone()))
        .collect();
    let nodes = c.nodes.expected(v);
    let ask = |version: String| {
        let q = Question {
            object: s.id.clone(),
            version,
            reporters: nodes.len() as u32,
            measure: r.measure,
            window_ms: r.window,
            max_age_ms: 20 * SECOND,
            min_events: r.least,
        };
        c.nodes.health.lock().unwrap().ask(&q, &nodes, now)
    };
    let answers: Vec<health::Answer> = versions.into_iter().map(ask).collect();
    let bad = answers.iter().filter(|x| x.judge(r.limit) == Judgement::Bad).filter_map(|x| x.value).max();
    let say = |n: u64| match r.measure {
        Measure::Time => format!("{n} ms"),
        _ => format!("{}.{:02} %", n / 10_000, n % 10_000 / 100),
    };
    let urgent = a.spec.get("urgent").and_then(Value::as_bool).unwrap_or(true);
    let next = a.spec.get("next").and_then(Value::as_text).map_or_else(
        || format!("kermanich why {about} -n {}", v.path(&a.namespace)),
        |t| t.chars().filter(|c| !c.is_control()).collect(),
    );
    let (name, text, after) = if let Some(n) = bad {
        let what =
            if r.measure == Measure::Time { "95 of 100 requests take up to" } else { "failed requests:" };
        (
            format!("alert:{place}"),
            format!("{about}: {what} {}, the limit is {}", say(n), say(r.limit)),
            r.after,
        )
    } else if !answers.is_empty()
        && answers.iter().all(|x| matches!(x.state, health::State::Failed | health::State::Stale))
    {
        // No numbers are no good news. A service without requests does not come here: it has numbers.
        (
            format!("alert:{place}/blind"),
            format!("{about}: there are no numbers to look at"),
            r.after.max(15 * MINUTE),
        )
    } else {
        return None;
    };
    Some(Finding { name, text, next, urgent, since: now, after, machine: String::new() })
}

// ---- when somebody is told ----

/// What was found and may be told.
struct Pending {
    first: u64,
    /// Grows while it is there and shrinks while it is away. So several short ones in a row are not one long one,
    /// and what is there most of the time is told all the same.
    there: u64,
}

/// What only the one that leads now remembers.
#[derive(Default)]
struct Memory {
    pending: BTreeMap<String, Pending>,
    /// Alerts that are not found any more, and since when.
    absent: BTreeMap<String, u64>,
    /// When it looked last.
    stepped: u64,
    /// When everything was looked at last. Only then the outside is told that all is well.
    looked: u64,
    /// By receiver: attempts that failed, and when to try again.
    again: BTreeMap<String, (u32, u64)>,
    /// The calls to the address for `alive`.
    alive: Alive,
}
#[derive(Clone, Debug, Default)]
struct Alive {
    last: u64,
    tried: u64,
    wrong: Option<(u64, String)>,
}
/// How the program reaches others.
pub trait Outward: Send + Sync {
    /// Status and nothing else. Whatever it says about a failure has no address in it.
    fn call<'a>(
        &'a self,
        method: &'a str,
        url: &'a str,
        id: &'a str,
        body: Vec<u8>,
    ) -> BoxFuture<'a, Result<u16, String>>;
    fn mail<'a>(&'a self, m: &'a kermanich_github::mail::Mail) -> BoxFuture<'a, Result<(), String>>;
    /// Members of the store that do not answer.
    fn silent(&self) -> Vec<Silent>;
}
pub struct Alerts {
    c: Context,
    out: Arc<dyn Outward>,
    m: Mutex<Memory>,
}
struct Message {
    id: String,
    subject: String,
    new: Vec<AlertRow>,
    ended: Vec<AlertRow>,
    /// Told before, and still there.
    still: usize,
}

fn telemetry(v: &View) -> Option<Object> {
    v.of_kind("Telemetry").into_iter().find(|t| t.state == State::Wanted)
}
/// The daily quiet time.
fn sleeps(s: &Settings, now: u64) -> bool {
    let Some((from, until, zone)) = &s.quiet else { return false };
    let Ok(at) = jiff::Timestamp::from_millisecond(now as i64) else { return false };
    let Ok(z) = at.in_tz(zone) else { return false };
    let m = i64::from(z.hour()) * 60 + i64::from(z.minute());
    if from < until { (*from..*until).contains(&m) } else { m >= *from || m < *until }
}
fn hushed(quiet: &[QuietRow], a: &AlertRow, now: u64) -> bool {
    quiet.iter().any(|q| q.until > now && (q.alert == ALL || q.alert == a.name))
}
/// What a receiver should hear now. `None`: nothing, or not yet.
fn message(
    installation: &str,
    s: &Settings,
    r: &ReceiverRow,
    all: &[AlertRow],
    quiet: &[QuietRow],
    now: u64,
) -> Option<Message> {
    let night = sleeps(s, now);
    // Nobody can be told over a way that is broken that it is broken.
    let own = format!("receiver:{}", r.name);
    let hear = |a: &&AlertRow| a.name != own && !hushed(quiet, a, now) && (a.urgent || !night);
    let (mut new, mut ended, mut still, mut oldest) = (vec![], vec![], 0, u64::MAX);
    for a in all {
        let told = r.told.get(&a.name);
        let (news, at) = match (a.ended, told) {
            (0, None) => (true, a.fired),
            // It got worse, or is another one than the one that was told.
            (0, Some(at)) if *at < a.fired => (true, a.fired),
            (0, Some(at)) => (at + s.repeat <= now, *at),
            (_, None) => continue,
            (end, Some(_)) => (true, end),
        };
        if !news || !hear(&a) {
            still += usize::from(a.ended == 0 && told.is_some());
            continue;
        }
        oldest = oldest.min(at);
        if a.ended == 0 { new.push(a.clone()) } else { ended.push(a.clone()) }
    }
    if new.is_empty() && ended.is_empty() || oldest + GROUP > now || r.last + APART > now {
        return None;
    }
    new.sort_by_key(|a| (!a.urgent, a.since));
    let mut h = Sha256::new();
    h.update(format!("{installation}\n{}\n", r.name));
    for a in new.iter().chain(&ended) {
        let told = r.told.get(&a.name).unwrap_or(&0);
        h.update(format!("{} {} {} {} {told}\n", a.name, a.fired, a.ended, a.urgent));
    }
    let id = h.finalize().iter().take(12).map(|b| format!("{b:02x}")).collect();
    let subject = match (new.as_slice(), ended.as_slice()) {
        ([a], []) => a.text.clone(),
        ([], [a]) => format!("over: {}", a.text),
        ([], e) => format!("{} alerts are over", e.len()),
        (n, []) => format!("{} alerts", n.len()),
        (n, e) => format!("{} new or going on, {} over", n.len(), e.len()),
    };
    Some(Message { id, subject: format!("[{installation}] {subject}"), new, ended, still })
}
fn clock(ms: u64) -> String {
    jiff::Timestamp::from_millisecond(ms as i64).map(|t| format!("{t:.0}")).unwrap_or_default()
}
impl Message {
    fn text(&self, now: u64) -> String {
        let mut o = vec![];
        for a in self.new.iter().take(SHOWN) {
            let word = if a.urgent { "ALERT" } else { "alert" };
            o.push(format!(
                "{word}: {}\n  for {}, since {}\n  next: {}\n  docs: {}",
                a.text,
                duration(now.saturating_sub(a.since)),
                clock(a.since),
                a.next,
                docs(&a.name)
            ));
        }
        o.extend((self.new.len() > SHOWN).then(|| format!("and {} more alerts", self.new.len() - SHOWN)));
        o.extend(
            self.ended.iter().take(SHOWN).map(|a| {
                format!("over: {}\n  it took {}", a.text, duration(a.ended.saturating_sub(a.since)))
            }),
        );
        o.extend(
            (self.ended.len() > SHOWN)
                .then(|| format!("and {} more that are over", self.ended.len() - SHOWN)),
        );
        o.extend((self.still > 0).then(|| format!("{} told before still go on", self.still)));
        o.push("All of them: kermanich alert".into());
        o.join("\n\n") + "\n"
    }
    fn json(&self, installation: &str, now: u64) -> Vec<u8> {
        let one = |a: &AlertRow| {
            json!({"name": a.name, "text": a.text, "next": a.next, "urgent": a.urgent, "since": clock(a.since),
                "docs": docs(&a.name), "ended": (a.ended > 0).then(|| clock(a.ended))})
        };
        json!({"version": 1, "id": self.id, "installation": installation, "at": clock(now), "subject": self.subject,
            "alerts": self.new.iter().map(one).collect::<Vec<_>>(),
            "ended": self.ended.iter().map(one).collect::<Vec<_>>(), "goingOn": self.still})
        .to_string()
        .into_bytes()
    }
    /// `&`, `<` and `>` begin links and mentions there.
    fn slack(&self, now: u64) -> Vec<u8> {
        let t = format!("*{}*\n{}", self.subject, self.text(now));
        let t = t.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
        json!({"text": t}).to_string().into_bytes()
    }
}

/// Repeats a change until nobody interferes, and writes nothing when there is nothing to write.
async fn change(db: &Db, mut f: impl FnMut(&View, &mut Tx) -> Option<()>) -> Result<(), Fault> {
    loop {
        let (v, mut tx) = (db.view(), db.tx("core"));
        if f(&v, &mut tx).is_none() || tx.is_empty() {
            return Ok(());
        }
        match db.commit(tx).await {
            Ok(_) => return Ok(()),
            Err(crate::db::WriteError::Conflict(_)) => sleep_ms(5).await,
            Err(e) => return Err(e.into()),
        }
    }
}

impl Alerts {
    pub fn new(c: Context, out: Arc<dyn Outward>) -> Arc<Alerts> {
        Arc::new(Alerts { c, out, m: Mutex::default() })
    }
    /// Ends only when it is dropped, with the term of the one that leads.
    pub async fn run(&self) {
        tokio::join!(self.watch(), self.tell(), self.live());
    }
    async fn watch(&self) {
        loop {
            sleep_ms(EVERY).await;
            let begin = tokio::time::Instant::now();
            if let Err(f) = self.step().await {
                eprintln!("core: alerts are not written down: {}", f.text);
            }
            // At most a twentieth of the time, also with very many objects.
            tokio::time::sleep(begin.elapsed() * 19).await;
        }
    }
    /// Looks once and writes down what changed.
    async fn step(&self) -> Result<(), Fault> {
        let v = self.c.db.view();
        // A core of the release before would lead without knowing of it.
        if v.format() < 2 {
            return Ok(());
        }
        let s = telemetry(&v).and_then(|t| settings(&t.spec).ok()).unwrap_or_default();
        let now = self.c.db.world.now();
        let rows = v.rows::<AlertRow>("");
        let known: BTreeSet<String> = rows.iter().filter(|r| r.ended == 0).map(|r| r.name.clone()).collect();
        let mut found = look(&self.c, &v, &s, &self.out.silent(), &known);
        found.extend(self.broken(&v, &s));
        #[cfg(test)]
        for f in &found {
            assert_ne!(
                page_of(&f.name),
                "index",
                "`{}` needs a page in docs/alerts, and a line in PAGES",
                f.name
            );
        }
        let seen: BTreeSet<String> = self.c.nodes.each(|_, l| l.name.clone()).into_iter().collect();
        let there: BTreeSet<String> = v.rows::<MachineRow>("").into_iter().map(|m| m.name).collect();
        let (fire, end) = {
            let mut m = self.m.lock().unwrap();
            let step = now.saturating_sub(m.stepped).min(2 * EVERY);
            m.stepped = now;
            m.pending.retain(|n, p| {
                if found.iter().any(|f| f.name == *n) {
                    p.there += step;
                    return true;
                }
                p.there = p.there.saturating_sub(step);
                p.there > 0
            });
            for f in &found {
                let new = Pending { first: f.since.min(now), there: 0 };
                m.pending.entry(f.name.clone()).or_insert(new);
                m.absent.remove(&f.name);
            }
            let ripe = |f: &&Finding| {
                f.since + f.after <= now || m.pending.get(&f.name).is_some_and(|p| p.there >= f.after)
            };
            let mut fire: Vec<(Finding, u64)> =
                found.iter().filter(ripe).map(|f| (f.clone(), m.pending[&f.name].first)).collect();
            fire.sort_by_key(|f| !f.0.urgent);
            let mut end = vec![];
            for r in rows.iter().filter(|r| r.ended == 0 && !found.iter().any(|f| f.name == r.name)) {
                // A machine that says nothing does not say that its disk is empty again.
                if !r.machine.is_empty() && there.contains(&r.machine) && !seen.contains(&r.machine) {
                    continue;
                }
                let since = *m.absent.entry(r.name.clone()).or_insert(now);
                if since + GONE <= now {
                    end.push((r.name.clone(), since));
                }
            }
            m.absent.retain(|n, _| known.contains(n));
            (fire, end)
        };
        change(&self.c.db, |v, tx| {
            let rows: BTreeMap<String, AlertRow> =
                v.rows::<AlertRow>("").into_iter().map(|r| (r.name.clone(), r)).collect();
            let receivers = v.rows::<ReceiverRow>("");
            let mut room = MOST.saturating_sub(rows.len());
            let detail = |r: &AlertRow| {
                Value::map([("alert", r.name.as_str().into()), ("text", r.text.as_str().into())])
            };
            for (f, since) in &fire {
                let old = rows.get(&f.name);
                let same = |r: &&AlertRow| r.ended == 0 && (r.urgent || !f.urgent);
                if old.filter(same).is_some() || (old.is_none() && room == 0) {
                    continue;
                }
                room -= usize::from(old.is_none());
                let r = AlertRow {
                    rev: old.map_or(0, |o| o.rev),
                    name: f.name.clone(),
                    text: f.text.clone(),
                    next: f.next.clone(),
                    urgent: f.urgent,
                    since: old.map_or(*since, |o| o.since),
                    // One that comes back before anybody heard of its end is no news. One that got worse is.
                    fired: old.filter(|o| o.ended > 0 && o.urgent == f.urgent).map_or(now, |o| o.fired),
                    ended: 0,
                    machine: f.machine.clone(),
                };
                tx.audit(None, "alert", detail(&r));
                tx.put(r);
            }
            for (name, at) in &end {
                if let Some(r) = rows.get(name).filter(|r| r.ended == 0) {
                    tx.audit(None, "alert is over", detail(r));
                    tx.put(AlertRow { ended: *at, ..r.clone() });
                }
            }
            for r in rows.values().filter(|r| r.ended > 0 && !fire.iter().any(|f| f.0.name == r.name)) {
                if r.ended + STALE < now || !receivers.iter().any(|x| x.told.contains_key(&r.name)) {
                    tx.drop_row(r.clone());
                }
            }
            for r in receivers.into_iter().filter(|r| !s.to.iter().any(|x| x.name == r.name)) {
                tx.drop_row(r);
            }
            for q in v.rows::<QuietRow>("").into_iter().filter(|q| q.until <= now) {
                tx.drop_row(q);
            }
            Some(())
        })
        .await?;
        self.m.lock().unwrap().looked = now;
        Ok(())
    }
    /// Receivers that cannot be reached, for the others.
    fn broken(&self, v: &View, s: &Settings) -> Vec<Finding> {
        let one = |name: &str, since: u64, why: &str| Finding {
            name: format!("receiver:{name}"),
            text: format!("alerts do not reach `{name}`: {why}"),
            next: "kermanich alert test".into(),
            urgent: true,
            since,
            after: 10 * MINUTE,
            machine: String::new(),
        };
        let rows = v.rows::<ReceiverRow>("").into_iter().filter(|r| s.to.iter().any(|x| x.name == r.name));
        let mut out: Vec<Finding> =
            rows.filter_map(|r| r.wrong.as_ref().map(|w| one(&r.name, w.0, &w.1))).collect();
        let alive = self.m.lock().unwrap().alive.wrong.clone();
        out.extend(alive.filter(|_| s.alive.is_some()).map(|w| one("alive", w.0, &w.1)));
        out
    }

    /// Each receiver by itself, so that a slow one holds up nobody.
    async fn tell(&self) {
        loop {
            sleep_ms(5 * SECOND).await;
            let v = self.c.db.view();
            if v.format() < 2 {
                continue;
            }
            let Some(t) = telemetry(&v) else { continue };
            let Ok(s) = settings(&t.spec) else { continue };
            let all = v.rows::<AlertRow>("");
            if all.is_empty() {
                continue;
            }
            let work = s.to.iter().map(|r| self.tell_one(&v, &t, &s, r, &all)).collect();
            together(work).await;
        }
    }
    async fn tell_one(&self, v: &View, t: &Object, s: &Settings, r: &Receiver, all: &[AlertRow]) {
        let now = self.c.db.world.now();
        let row = v.row::<ReceiverRow>(&r.name);
        let row = row.unwrap_or_else(|| ReceiverRow { name: r.name.clone(), ..Default::default() });
        if self.m.lock().unwrap().again.get(&r.name).is_some_and(|a| a.1 > now) {
            return;
        }
        let quiet = v.rows::<QuietRow>("");
        let Some(m) = message(&self.c.installation, s, &row, all, &quiet, now) else { return };
        // Whoever leads no more fails here and sends nothing.
        let mut sending = row.clone();
        sending.sending.clone_from(&m.id);
        let mut tx = self.c.db.tx("core");
        tx.put(sending);
        if self.c.db.commit(tx).await.is_err() {
            return;
        }
        let done = self.send(v, t, r, &m).await;
        // What changes while a message is on its way is not in it.
        let (began, now) = (now, self.c.db.world.now());
        {
            let mut mem = self.m.lock().unwrap();
            match &done {
                Ok(()) => drop(mem.again.remove(&r.name)),
                Err(_) => {
                    let a = mem.again.entry(r.name.clone()).or_default();
                    // 30 s, doubling to 10 min.
                    *a = (a.0 + 1, now + ((30 * SECOND) << a.0.min(5)).min(10 * MINUTE));
                }
            }
        }
        let wrote = change(&self.c.db, |v, tx| {
            let mut x = v.row::<ReceiverRow>(&r.name)?;
            match &done {
                Ok(()) => {
                    x.told.extend(m.new.iter().map(|a| (a.name.clone(), began)));
                    // One that came back meanwhile is told as new.
                    x.told.retain(|n, _| !m.ended.iter().any(|a| a.name == *n));
                    let rows = v.rows::<AlertRow>("");
                    x.told.retain(|n, _| rows.iter().any(|a| a.name == *n));
                    (x.last, x.wrong) = (now, None);
                    x.sending.clear();
                }
                Err(why) => {
                    let since = x.wrong.as_ref().map_or(now, |w| w.0);
                    let new = Some((since, why.clone()));
                    if x.wrong == new {
                        return None;
                    }
                    x.wrong = new;
                }
            }
            tx.put(x);
            Some(())
        });
        if let Err(f) = wrote.await {
            eprintln!("core: it is not written down whether `{}` heard of an alert: {}", r.name, f.text);
        }
        if let Err(why) = done {
            eprintln!("core: an alert did not reach `{}`: {why}", r.name);
        }
    }
    /// One value of a secret that lists the `Telemetry` in its `access`. It is asked for each time and not kept.
    async fn secret(&self, v: &View, t: &Object, label: &str) -> Result<Vec<(String, Hidden)>, String> {
        let s = v.named(&t.namespace, label).ok_or_else(|| format!("there is no {label}"))?;
        let version = crate::courier::version(&s);
        if version == 0 {
            return Err(format!("{label} has no value yet: kermanich secret set"));
        }
        let what = secret::what(&s, version);
        let q = secrets::Request::Use { what, for_object: t.id.clone() };
        match self.c.courier.ask(q).await {
            Ok(secrets::Reply::Values(l)) => Ok(l),
            Ok(_) => Err(format!("{label} cannot be read")),
            Err(f) => Err(format!("{label} cannot be read ({})", code(&f.code))),
        }
    }
    async fn text(&self, v: &View, t: &Object, label: &str, key: &str) -> Result<String, String> {
        let all = self.secret(v, t, label).await?;
        let one = all.iter().find(|k| k.0 == key).ok_or_else(|| format!("{label} has no `{key}`"))?;
        let text =
            std::str::from_utf8(one.1.reveal()).map_err(|_| format!("`{key}` in {label} is no text"))?;
        Ok(text.trim().to_owned())
    }
    async fn send(&self, v: &View, t: &Object, r: &Receiver, m: &Message) -> Result<(), String> {
        let now = self.c.db.world.now();
        let good = |n: u16| if (200..300).contains(&n) { Ok(()) } else { Err(format!("answers {n}")) };
        match &r.way {
            Way::Webhook { address, slack } => {
                let url = self.text(v, t, address, "url").await?;
                let body = if *slack { m.slack(now) } else { m.json(&self.c.installation, now) };
                good(self.out.call("POST", &url, &m.id, body).await?)
            }
            Way::Alive { address } => {
                let url = self.text(v, t, address, "url").await?;
                good(self.out.call("GET", &url, "", vec![]).await?)
            }
            Way::Mail { server, from, to, login } => {
                let login = match login {
                    None => None,
                    Some(l) => {
                        let mut all = self.secret(v, t, l).await?;
                        let user = all.iter().find(|k| k.0 == "username").map(|k| k.1.reveal().to_vec());
                        let user = user.and_then(|u| String::from_utf8(u).ok());
                        let at = all.iter().position(|k| k.0 == "password");
                        let (Some(user), Some(at)) = (user, at) else {
                            return Err(format!("{l} has no `username` and `password`"));
                        };
                        Some((user, all.swap_remove(at).1))
                    }
                };
                let mail = kermanich_github::mail::Mail {
                    server: server.clone(),
                    from: from.clone(),
                    to: to.clone(),
                    login,
                    id: m.id.clone(),
                    subject: m.subject.clone(),
                    text: m.text(now),
                    at: now,
                };
                self.out.mail(&mail).await
            }
        }
    }

    /// The dead man's handle: as long as this member leads and has looked at everything a moment ago, an
    /// address outside is called. When the calls stop, whoever is there tells people.
    async fn live(&self) {
        loop {
            sleep_ms(5 * SECOND).await;
            let v = self.c.db.view();
            let now = self.c.db.world.now();
            let Some(t) = telemetry(&v) else { continue };
            let Some((r, every)) = settings(&t.spec).ok().and_then(|s| s.alive) else {
                self.m.lock().unwrap().alive = Alive::default();
                continue;
            };
            {
                let mut m = self.m.lock().unwrap();
                if m.looked + 2 * MINUTE < now || m.alive.tried + every > now {
                    continue;
                }
                m.alive.tried = now;
            }
            // It may lead no more and not know it yet. The others have to agree.
            let sure = tokio::time::timeout(std::time::Duration::from_secs(10), self.c.db.confirmed()).await;
            if sure != Ok(true) {
                continue;
            }
            let nothing =
                Message { id: String::new(), subject: String::new(), new: vec![], ended: vec![], still: 0 };
            let done = self.send(&v, &t, &r, &nothing).await;
            let mut m = self.m.lock().unwrap();
            match done {
                Ok(()) => (m.alive.last, m.alive.wrong) = (now, None),
                Err(why) => m.alive.wrong = Some((m.alive.wrong.as_ref().map_or(now, |w| w.0), why)),
            }
        }
    }

    // ---- for people ----

    pub fn view(&self) -> AlertsView {
        let (v, now) = (self.c.db.view(), self.c.db.world.now());
        let s = telemetry(&v).and_then(|t| settings(&t.spec).ok()).unwrap_or_default();
        let rows = v.rows::<ReceiverRow>("");
        let kind = |w: &Way| match w {
            Way::Webhook { .. } => "webhook",
            Way::Mail { .. } => "mail",
            Way::Alive { .. } => "alive",
        };
        let one = |r: &Receiver| {
            let row = rows.iter().find(|x| x.name == r.name);
            ReceiverView {
                name: r.name.clone(),
                kind: kind(&r.way).into(),
                last: row.map_or(0, |x| x.last),
                wrong: row.and_then(|x| x.wrong.as_ref()).map(|w| w.1.clone()),
            }
        };
        let mut receivers: Vec<ReceiverView> = s.to.iter().map(one).collect();
        if let Some((r, _)) = &s.alive {
            let a = self.m.lock().unwrap().alive.clone();
            receivers.push(ReceiverView { last: a.last, wrong: a.wrong.map(|w| w.1), ..one(r) });
        }
        let quiet = v.rows::<QuietRow>("").into_iter().filter(|q| q.until > now);
        let mut alerts = list(&v);
        {
            let m = self.m.lock().unwrap();
            for a in alerts.iter_mut().filter(|a| a.ended == 0) {
                a.away = m.absent.get(&a.name).copied().unwrap_or(0);
            }
        }
        AlertsView {
            alerts,
            receivers,
            quiet: quiet
                .map(|q| QuietView {
                    alert: (q.alert != ALL).then_some(q.alert),
                    until: q.until,
                    by: q.by,
                    reason: q.reason,
                })
                .collect(),
        }
    }
    /// `None`: not about alerts.
    pub async fn answer(&self, who: &str, q: &ClusterRequest) -> Option<Result<ClusterReply, Fault>> {
        let done = match q {
            ClusterRequest::Alerts => Ok(self.view()),
            ClusterRequest::QuietAlerts { alert, for_ms, reason } => {
                self.quiet(who, q, alert.as_deref(), *for_ms, reason).await.map(|()| self.view())
            }
            ClusterRequest::TestAlerts => self.test(who).await,
            _ => return None,
        };
        Some(done.map(ClusterReply::Alerts))
    }
    async fn quiet(
        &self,
        who: &str,
        q: &ClusterRequest,
        alert: Option<&str>,
        for_ms: u64,
        reason: &str,
    ) -> Result<(), Fault> {
        const LONGEST: u64 = 30 * 24 * HOUR;
        if for_ms > LONGEST {
            return Err(Fault::new("TooLong", "nobody remembers it after 30 days")
                .fix("leave a rule out with `alerts.off` in Telemetry"));
        }
        if reason.len() > 300 {
            return Err(Fault::new("BadRequest", "the reason is longer than 300 characters"));
        }
        let key = alert.unwrap_or(ALL);
        loop {
            let (v, mut tx) = (self.c.db.view(), self.c.db.tx(who));
            // Again here, so that a right that was just taken away is not used.
            crate::people::check(&v, who, &Request::Cluster(q.clone()))?;
            if v.format() < 2 {
                return Err(Fault::new("UpgradeNotFinished", "older cores do not know alerts")
                    .fix("kermanich upgrade finish"));
            }
            let old = v.row::<QuietRow>(key);
            if for_ms > 0 && key != ALL && v.row::<AlertRow>(key).is_none() {
                return Err(Fault::new("NotFound", "there is no such alert now").fix("kermanich alert"));
            }
            let d = Value::map([
                ("alert", key.into()),
                ("minutes", Value::Int((for_ms / MINUTE) as i64)),
                ("reason", reason.into()),
            ]);
            match (for_ms, old) {
                (0, None) => return Ok(()),
                (0, Some(q)) => {
                    tx.audit(None, "alerts are told again", d);
                    tx.drop_row(q);
                }
                (ms, old) => {
                    tx.audit(None, "alerts are quiet", d);
                    let until = tx.now + ms;
                    let rev = old.map_or(0, |q| q.rev);
                    tx.put(QuietRow { rev, alert: key.into(), until, by: who.into(), reason: reason.into() });
                }
            }
            match self.c.db.commit(tx).await {
                Ok(_) => return Ok(()),
                Err(crate::db::WriteError::Conflict(_)) => sleep_ms(5).await,
                Err(e) => return Err(e.into()),
            }
        }
    }
    /// At once, to everybody. What was told about real alerts does not change.
    async fn test(&self, who: &str) -> Result<AlertsView, Fault> {
        let v = self.c.db.view();
        let t = telemetry(&v).ok_or_else(|| {
            Fault::new("NoReceiver", "no `Telemetry` says who is told")
                .fix("kermanich explain Telemetry.alerts")
        })?;
        let s = settings(&t.spec).map_err(|e| Fault::new("BadSettings", format!("{} {}", e.0, e.1)))?;
        let now = self.c.db.world.now();
        let id = format!("test-{now}");
        let subject = format!("[{}] this is a test, and nothing is wrong", self.c.installation);
        let m = Message { id, subject, new: vec![], ended: vec![], still: 0 };
        let mut all: Vec<&Receiver> = s.to.iter().collect();
        all.extend(s.alive.as_ref().map(|a| &a.0));
        let mut tx = self.c.db.tx(who);
        tx.audit(None, "test of the alerts", Value::Null);
        self.c.db.commit(tx).await?;
        let said: Mutex<BTreeMap<String, Option<String>>> = Mutex::default();
        together(
            all.into_iter()
                .map(|r| async {
                    let done = self.send(&v, &t, r, &m).await;
                    said.lock().unwrap().insert(r.name.clone(), done.err());
                })
                .collect(),
        )
        .await;
        let (mut view, said) = (self.view(), said.into_inner().unwrap());
        for r in &mut view.receivers {
            if let Some(wrong) = said.get(&r.name) {
                (r.last, r.wrong) = (if wrong.is_none() { now } else { r.last }, wrong.clone());
            }
        }
        Ok(view)
    }
}
/// What is told or waits to be told, for `status` too.
pub fn list(v: &View) -> Vec<AlertView> {
    if v.format() < 2 {
        return vec![];
    }
    let one = |a: AlertRow| AlertView {
        docs: docs(&a.name),
        name: a.name,
        text: a.text,
        next: a.next,
        urgent: a.urgent,
        since: a.since,
        ended: a.ended,
        away: 0,
    };
    let mut all: Vec<AlertView> = v.rows::<AlertRow>("").into_iter().map(one).collect();
    all.sort_by_key(|a| (a.ended > 0, !a.urgent, a.since));
    all
}
/// Waits for all of them at the same time.
async fn together<F: Future<Output = ()>>(all: Vec<F>) {
    let mut all: Vec<_> = all.into_iter().map(|f| Some(Box::pin(f))).collect();
    std::future::poll_fn(|cx| {
        for f in &mut all {
            if f.as_mut().is_some_and(|x| x.as_mut().poll(cx).is_ready()) {
                *f = None;
            }
        }
        if all.iter().all(Option::is_none) { std::task::Poll::Ready(()) } else { std::task::Poll::Pending }
    })
    .await;
}
