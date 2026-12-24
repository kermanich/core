//! Text and JSON for people and scripts.
use kermanich_model::{Action, Answer, Certainty, Loss, Object, PlanLine, State, Value};
use kermanich_proto::client::{AuditEntry, Listed, Operation, Plan};
use serde_json::{Value as Json, json};
use std::time::{SystemTime, UNIX_EPOCH};

/// Colour, or none when nobody looks.
pub struct Paint(pub bool);
impl Paint {
    fn code(&self, n: u8, s: &str) -> String {
        if self.0 { format!("\x1b[{n}m{s}\x1b[0m") } else { s.to_owned() }
    }
    pub fn bold(&self, s: &str) -> String {
        self.code(1, s)
    }
    pub fn good(&self, s: &str) -> String {
        self.code(32, s)
    }
    pub fn warn(&self, s: &str) -> String {
        self.code(33, s)
    }
    pub fn bad(&self, s: &str) -> String {
        self.code(31, s)
    }
}

/// Names and texts may come from anybody's repository, so they must not control the terminal.
pub fn clean(s: &str) -> String {
    s.chars().map(|c| if c.is_control() { ' ' } else { c }).collect()
}

/// Like `Value::to_json`, but also for what is no plain data.
pub fn json_of(v: &Value) -> Json {
    match v {
        Value::List(l) => l.iter().map(json_of).collect(),
        Value::Map(m) => Json::Object(m.iter().map(|(k, v)| (k.clone(), json_of(v))).collect()),
        Value::Bytes(b) => json!({"bytes": b.len()}),
        Value::Unknown { until, why } => json!({"unknownUntil": until, "why": why}),
        Value::Secret { secret, version, key } => json!({"secret": secret, "version": version, "key": key}),
        plain => plain.to_json().unwrap_or_default(),
    }
}
/// A value in one line.
pub fn short(v: &Value) -> String {
    let t = match v {
        Value::Null => "nothing".into(),
        Value::Text(t) | Value::Decimal(t) => t.clone(),
        Value::Unknown { .. } => "(not known yet)".into(),
        Value::Secret { .. } => "(secret)".into(),
        Value::Bytes(_) => "(bytes)".into(),
        v => json_of(v).to_string(),
    };
    let t = clean(&t);
    if t.chars().count() > 60 { t.chars().take(57).collect::<String>() + "…" } else { t }
}

pub fn state(s: State) -> &'static str {
    match s {
        State::Wanted => "wanted",
        State::Retiring => "retiring",
        State::Detached => "detached",
        State::Gone => "gone",
    }
}
pub fn json_object(l: &Listed) -> Json {
    let o = &l.object;
    json!({
        "id": o.id, "kind": o.kind, "name": o.name, "namespace": l.namespace, "definition": o.definition,
        "state": state(o.state), "ready": o.is_ready(), "owner": o.owner,
        "origin": {
            "target": o.origin.target, "commit": o.origin.commit, "file": o.origin.file, "line": o.origin.line,
            "by": o.origin.by,
        },
        "spec": json_of(&o.spec), "specVersion": o.spec_version, "status": json_of(&o.status),
        "private": json_of(&o.engine_state), "revision": o.revision, "created": o.created,
        "conditions": o.conditions.iter().map(|c| json!({
            "name": c.name, "answer": format!("{:?}", c.answer), "reason": c.reason, "text": c.text,
            "fix": c.fix, "since": c.since,
        })).collect::<Vec<_>>(),
    })
}

fn ready(o: &Object, p: &Paint) -> (String, String) {
    let c = o.condition("Ready");
    let word = match (o.state, c.map(|c| c.answer)) {
        (State::Detached, _) => p.warn("detached"),
        (State::Retiring, _) => p.warn("retiring"),
        (State::Gone, _) => "gone".into(),
        (_, Some(Answer::Yes)) => p.good("ready"),
        (_, Some(Answer::No)) => p.bad("not ready"),
        _ => p.warn("unknown"),
    };
    let text = match o.state {
        State::Detached => "its target left Git. It keeps running, and nothing manages it".into(),
        _ => c.filter(|c| c.answer != Answer::Yes).map_or(String::new(), |c| clean(&c.text)),
    };
    (word, text)
}
pub fn age(since: u64) -> String {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
    match now.saturating_sub(since) / 1000 {
        s @ 0..120 => format!("{s}s"),
        s @ 120..7200 => format!("{}m", s / 60),
        s @ 7200..172_800 => format!("{}h", s / 3600),
        s => format!("{}d", s / 86_400),
    }
}

/// Columns as wide as their longest cell. Colour codes do not count.
pub fn table(rows: &[Vec<String>]) -> String {
    let width = |s: &str| {
        let mut n = 0;
        let mut code = false;
        for c in s.chars() {
            match c {
                '\x1b' => code = true,
                'm' if code => code = false,
                _ if code => {}
                _ => n += 1,
            }
        }
        n
    };
    let columns = rows.iter().map(Vec::len).max().unwrap_or(0);
    let widths: Vec<usize> = (0..columns)
        .map(|i| rows.iter().filter_map(|r| r.get(i)).map(|c| width(c)).max().unwrap_or(0))
        .collect();
    let mut out = String::new();
    for r in rows {
        let mut line = String::new();
        for (c, w) in r.iter().zip(&widths) {
            line += c;
            line += &" ".repeat(w - width(c) + 2);
        }
        out += line.trim_end();
        out.push('\n');
    }
    out
}

pub fn objects(l: &[Listed], p: &Paint) -> String {
    if l.is_empty() {
        return "nothing\n".into();
    }
    let mut rows = vec![["NAMESPACE", "OBJECT", "READY", "VERSION", "AGE", ""].map(str::to_owned).to_vec()];
    for x in l {
        let o = &x.object;
        let (word, text) = ready(o, p);
        let version = o.status.get("version").map(short).unwrap_or_default();
        let version = version.chars().take(12).collect();
        rows.push(vec![clean(&x.namespace), clean(&o.label()), word, version, age(o.created), text]);
    }
    table(&rows)
}
pub fn object(l: &Listed, copies: &[Value], p: &Paint) -> String {
    let o = &l.object;
    let (word, text) = ready(o, p);
    let mut t = format!("{} in {}: {word}\n", clean(&o.label()), clean(&l.namespace));
    if !text.is_empty() {
        t += &format!("  {text}\n");
    }
    t += &format!(
        "id         {}\ndefinition {}\ncreated    {} ago\n",
        o.id,
        clean(&o.definition),
        age(o.created)
    );
    match o.origin.commit.get(..8) {
        Some(c) => t += &format!("from       {}:{} at {}\n", clean(&o.origin.file), o.origin.line, clean(c)),
        None if !o.origin.by.is_empty() => t += &format!("from       {}\n", clean(&o.origin.by)),
        None => {}
    }
    for c in o.conditions.iter().filter(|c| c.name != "Ready") {
        t += &format!(
            "{}: {:?}, {} ({}, {} ago)\n",
            clean(&c.name),
            c.answer,
            clean(&c.text),
            clean(&c.reason),
            age(c.since)
        );
    }
    for (name, v) in [("spec", &o.spec), ("status", &o.status)] {
        if v.as_map().is_some_and(|m| !m.is_empty()) {
            t += &format!("\n{name}:\n{}", indented(v));
        }
    }
    if !copies.is_empty() {
        t += "\ncopies:\n";
        let keys: Vec<&String> = {
            let mut k: Vec<_> = copies.iter().filter_map(Value::as_map).flat_map(|m| m.keys()).collect();
            k.sort();
            k.dedup();
            k
        };
        let mut rows = vec![keys.iter().map(|k| k.to_uppercase()).collect::<Vec<_>>()];
        rows.extend(
            copies.iter().map(|c| keys.iter().map(|k| c.get(k).map(short).unwrap_or_default()).collect()),
        );
        t += &table(&rows);
    }
    t
}
fn indented(v: &Value) -> String {
    yaml(v).lines().map(|l| format!("  {l}\n")).collect()
}
/// YAML through the writer of the file format. Special values become readable maps first.
pub fn yaml(v: &Value) -> String {
    let t = kermanich_file::write(&Value::from_json(&json_of(v)), None);
    t.chars().filter(|c| *c == '\n' || !c.is_control()).collect()
}

/// Questions come as operations too, with their text and the possible answers in `state`.
pub fn is_question(o: &Operation) -> bool {
    o.state.starts_with("Question")
}
fn permit(o: &Operation) -> String {
    format!("kermanich {} {}", if is_question(o) { "answer" } else { "approve" }, clean(&o.id))
}
pub fn plan(x: &Plan, applied: bool, p: &Paint) -> String {
    let mut rows: Vec<(String, String, String)> = Vec::new();
    let mut waits: Vec<_> = x.waits_for.iter().collect();
    let real: Vec<&PlanLine> = x.lines.iter().filter(|l| l.action != Action::None).collect();
    let mut last = "";
    for (i, l) in x.lines.iter().enumerate() {
        let sign = match l.action {
            Action::None => " ",
            Action::Create => "+",
            Action::Delete => "-",
            Action::Replace => "±",
            Action::Move => ">",
            Action::Detach => "!",
            Action::Change | Action::Restart => "~",
        };
        let certainty: String = match &l.certainty {
            Certainty::Exact => "exact".into(),
            Certainty::Estimated => "estimated".into(),
            Certainty::UnknownUntil(s) => format!("unknown until {}", clean(s)),
            Certainty::CannotCheck(s) => format!("cannot be checked: {}", clean(s)),
        };
        let mut what = Vec::new();
        if l.before != Value::Null || l.after != Value::Null {
            what.push(format!("{} -> {}", short(&l.before), short(&l.after)));
        }
        match l.action {
            Action::Restart => what.push("restarts".into()),
            Action::Replace => what.push("is replaced".into()),
            Action::Detach => what.push("leaves Git, keeps running".into()),
            _ => {}
        }
        match &l.loss {
            Loss::Nothing => {}
            Loss::Data => what.push("LOSES DATA".into()),
            Loss::Named(n) => what.push(format!("LOSES {}", clean(n))),
        }
        if l.downtime_seconds > 0 {
            what.push(format!("down for about {} s", l.downtime_seconds));
        }
        if !l.why.is_empty() {
            what.push(clean(&l.why));
        }
        let name = clean(&l.object);
        let first = if l.path.is_empty() {
            format!("{sign} {name}")
        } else {
            if last != l.object {
                rows.push((format!("{sign} {name}"), String::new(), String::new()));
            }
            format!("    {sign} {}", clean(l.path.strip_prefix("spec.").unwrap_or(&l.path)))
        };
        // In brackets, because the text before it can be longer than its column, and would run into this one.
        rows.push((first, what.join(", "), format!("[{certainty}]")));
        last = &l.object;
        if x.lines.get(i + 1).is_none_or(|n| n.object != l.object) {
            for w in waits.extract_if(.., |w| w.object == l.object) {
                rows.push((format!("    waits for: {}", permit(w)), String::new(), String::new()));
            }
        }
    }
    let n = |s: &str| s.chars().count();
    let one = rows.iter().filter(|r| !r.1.is_empty()).map(|r| n(&r.0)).max().unwrap_or(0).clamp(22, 48);
    let two = rows.iter().map(|r| n(&r.1)).max().unwrap_or(0).min(60);
    let mut t = String::new();
    for (a, b, c) in &rows {
        let line = format!(
            "{a}{}  {b}{}  {c}",
            " ".repeat(one.saturating_sub(n(a))),
            " ".repeat(two.saturating_sub(n(b)))
        );
        let line = line.trim_end();
        t += &match a.trim_start().chars().next() {
            Some('+') => p.good(line),
            Some('-' | '±') => p.bad(line),
            Some('~' | '>' | '!') => p.warn(line),
            _ => line.to_owned(),
        };
        t.push('\n');
    }
    for w in waits {
        t += &format!("{}: {} waits for: {}\n", clean(&w.object), clean(&w.step), permit(w));
    }
    x.notes.iter().for_each(|n| t += &format!("note: {}\n", clean(n)));
    let mut seen: Vec<&str> = real.iter().map(|l| l.object.as_str()).collect();
    seen.sort();
    seen.dedup();
    let waiting: std::collections::BTreeSet<&str> = x.waits_for.iter().map(|w| w.object.as_str()).collect();
    if applied && !waiting.is_empty() {
        // "Applied" would sound as if it had happened.
        let some = if waiting.len() == 1 { "1 waits".into() } else { format!("{} wait", waiting.len()) };
        return t + &match seen.len() {
            0 | 1 => "1 change is ordered, and waits for a signature.\n".into(),
            n if n <= waiting.len() => format!("{n} changes are ordered, and all wait for a signature.\n"),
            n => format!("{n} changes are ordered. {some} for a signature.\n"),
        };
    }
    t += &match (seen.len(), x.waits_for.len()) {
        (0, 0) => return t + "No changes.\n",
        (1, 0) => "1 change.".to_owned(),
        (c, 0) => format!("{c} changes."),
        (1, 1) => "1 change, and it needs a person.".to_owned(),
        (c, 1) => format!("{c} changes, 1 needs a person."),
        (c, w) => format!("{c} changes, {w} need a person."),
    };
    t + if applied { " Applied.\n" } else { " Nothing was changed yet.\n" }
}
pub fn plan_code(x: &Plan) -> u8 {
    match (x.waits_for.is_empty(), x.lines.iter().any(|l| l.action != Action::None)) {
        (false, _) => 3,
        (true, true) => 2,
        (true, false) => 0,
    }
}
pub fn json_plan(x: &Plan) -> Json {
    let loss = |l: &Loss| match l {
        Loss::Nothing => Json::Null,
        Loss::Data => "data".into(),
        Loss::Named(n) => n.as_str().into(),
    };
    let certainty = |c: &Certainty| match c {
        Certainty::Exact => json!("exact"),
        Certainty::Estimated => json!("estimated"),
        Certainty::UnknownUntil(s) => json!({"unknownUntil": s}),
        Certainty::CannotCheck(s) => json!({"cannotCheck": s}),
    };
    json!({
        "hash": x.hash, "target": x.target, "notes": x.notes,
        "lines": x.lines.iter().map(|l| json!({
            "object": l.object, "action": format!("{:?}", l.action).to_lowercase(), "path": l.path,
            "before": json_of(&l.before), "after": json_of(&l.after), "certainty": certainty(&l.certainty),
            "why": l.why, "downtimeSeconds": l.downtime_seconds, "loses": loss(&l.loss),
        })).collect::<Vec<_>>(),
        "waitsFor": x.waits_for,
    })
}

/// `2026-12-19 20:31:07` in UTC (Howard Hinnant's civil_from_days).
pub fn time(millis: u64) -> String {
    let s = (millis / 1000) as i64;
    let (days, rest) = (s / 86_400 + 719_468, s % 86_400);
    let (era, doe) = (days / 146_097, days % 146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (d, m) = (doy - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 });
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y}-{m:02}-{d:02} {:02}:{:02}:{:02}", rest / 3600, rest / 60 % 60, rest % 60)
}
pub fn history(l: &[AuditEntry]) -> String {
    let row = |e: &AuditEntry| {
        let detail = if e.detail == Value::Null { String::new() } else { short(&e.detail) };
        vec![time(e.at), clean(&e.who), clean(&e.label), clean(&e.what), detail]
    };
    if l.is_empty() { "no entries\n".into() } else { table(&l.iter().map(row).collect::<Vec<_>>()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(o: &str, a: Action, path: &str, why: &str) -> PlanLine {
        PlanLine { path: path.into(), why: why.into(), ..PlanLine::new(o, a) }
    }
    #[test]
    fn plan_reads_like_the_spec() {
        let mut x =
            Plan { hash: "h".into(), target: "t".into(), lines: vec![], waits_for: vec![], notes: vec![] };
        assert_eq!((plan(&x, false, &Paint(false)).as_str(), plan_code(&x)), ("No changes.\n", 0));
        x.lines = vec![
            line("Postgres/orders", Action::Create, "", "new, class dev"),
            line("Config/switches", Action::Change, "", "packages/shop/config.yaml:7"),
            PlanLine {
                before: Value::Bool(false),
                after: Value::Bool(true),
                ..line("Config/switches", Action::Change, "spec.values.payByInvoice", "")
            },
            PlanLine {
                loss: Loss::Data,
                ..line("Volume/old-cache", Action::Delete, "", "can be undone for 7 days")
            },
        ];
        assert_eq!(plan_code(&x), 2);
        x.waits_for = vec![Operation {
            id: "op-7f3a".into(),
            object: "Volume/old-cache".into(),
            step: "delete".into(),
            plan_hash: "h".into(),
            loses: vec![],
            state: "waits".into(),
            question: String::new(),
            answers: vec![],
            details: Default::default(),
        }];
        assert_eq!(plan_code(&x), 3);
        let t = plan(&x, false, &Paint(false));
        println!("{t}");
        for want in [
            "+ Postgres/orders ",
            "    ~ values.payByInvoice ",
            "false -> true",
            "LOSES DATA, can be undone",
            "    waits for: kermanich approve op-7f3a\n",
            "3 changes, 1 needs a person. Nothing was changed yet.\n",
        ] {
            assert!(t.contains(want), "{want} not in\n{t}");
        }
        // A text that is longer than its column does not run into the word of its certainty.
        let long = "the old copy cannot be read, and whatever was written after the last backup is lost";
        x.lines.push(PlanLine {
            certainty: Certainty::CannotCheck("the node is away".into()),
            ..line("Config/switches", Action::Change, "spec.values.x", long)
        });
        let t = plan(&x, false, &Paint(false));
        assert!(t.contains("backup is lost  [cannot be checked: the node is away]\n"), "{t}");
        assert!(t.lines().all(|l| !l.contains("[") || l.contains("  [")), "{t}");
        x.lines.pop();
        let t = plan(&x, true, &Paint(false));
        assert!(t.ends_with("\n3 changes are ordered. 1 waits for a signature.\n"), "{t}");
        assert_eq!(json_plan(&x)["lines"][3]["loses"], "data");
        x.lines.retain(|l| l.object == "Volume/old-cache");
        let t = plan(&x, true, &Paint(false));
        assert!(t.ends_with("\n1 change is ordered, and waits for a signature.\n"), "{t}");
    }
    #[test]
    fn dates() {
        assert_eq!(time(0), "1970-01-01 00:00:00");
        assert_eq!(time(1_709_210_096_000), "2024-02-29 12:34:56");
        assert_eq!(time(1_797_708_539_000), "2026-12-19 19:28:59");
    }
}
