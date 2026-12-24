//! What `Request::Status` answers. The core builds this map, the command line prints it, and
//! `status --json` passes it on unchanged. Unknown fields are ignored, missing ones count as empty.
//!
//! ```yaml
//! installation: e2e
//! revision: 4711          # Int: the store's revision. Must not move while nothing changes
//! settled: true           # Bool: the last commit of every source is fetched and applied, and every
//!                         # object is Ready, or parked with a reason that only a person can clear
//! node: {name: a1-1, connected: true}
//! objects: {total: 9, ready: 9, detached: 0}
//! sources:                # one entry per target folder
//!   - repository: file:///srv/shop.git
//!     folder: targets/dev
//!     state: Applied      # Applied | Held | Detached | HistoryChanged | Unreachable | Refused | New
//!     commit: 3f2a…       # last applied, 40 characters, or empty
//!     seen: 77ab…         # last fetched
//!     text: ""            # one sentence, when the state is not Applied
//!     fix: ""
//!     errors:             # files that cannot be used; printed as `file:line: what`
//!       - {file: targets/dev/bad.yaml, line: 1, what: …}
//! waits:                  # one entry per operation that needs a person, printed with `kermanich approve <id>`
//!   - {id: op-7f3a, object: Postgres/orders, namespace: /shop, step: delete, loses: ["all data of …"]}
//! plans:                  # of these, plans with more than one object that waits, for `kermanich approve --plan`
//!   - {plan: 3f9a…, objects: 12}
//! problems:               # objects that are not ready and do not only wait for another object
//!   - {object: Service/shop, namespace: /shop, text: …, fix: …}
//! later:                  # changes that wait until the version before has been watched to its end
//!   - {object: Service/shop, namespace: /shop, text: …, fix: …}
//! alerts:                 # what `kermanich alert` lists, without those that are over
//!   - {name: "ready:/shop/Service/orders", text: …, next: …, urgent: true, since: 1770000000000}
//! notes: []               # sentences such as "the disk is nearly full"
//! ```
//!
//! Also expected from the core:
//! - `Get`, `Why`, `History`, `Copies` of an object that does not exist: `Fault` with code `NotFound`.
//!   A detached object still exists: `state: Detached`.
//! - `Sync` answers `Done` after the fetch was applied or held, and a `Fault` when it was refused.
//! - `Plan` without changes has empty `lines` (or only lines with `Action::None`).
use crate::show::{Paint, clean};
use kermanich_model::Value;

fn text<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(Value::as_text).unwrap_or("")
}
fn list<'a>(v: &'a Value, k: &str) -> &'a [Value] {
    v.get(k).and_then(Value::as_list).unwrap_or(&[])
}
fn number(v: &Value, k: &str) -> i64 {
    v.get(k).and_then(Value::as_int).unwrap_or(0)
}

pub fn print(v: &Value, p: &Paint) -> String {
    let mut o = Vec::new();
    let settled = v.get("settled").and_then(Value::as_bool);
    let word = match settled {
        Some(true) => p.good("settled"),
        Some(false) => p.warn("working"),
        None => p.warn("not known"),
    };
    let test = if text(v, "mode") == kermanich_proto::mode::TEST { "Test installation " } else { "" };
    o.push(format!("{test}{}: {word}, revision {}", clean(text(v, "installation")), number(v, "revision")));
    if let Some(n) = v.get("node") {
        let up = n.get("connected").and_then(Value::as_bool) == Some(true);
        let up = if up { "connected".into() } else { p.bad("not connected") };
        o.push(format!("node {}: {up}", clean(text(n, "name"))));
    }
    // Before anything else: whoever looks for a fault has to know that it is not what Git says.
    for s in list(v, "patched") {
        let (at, by) = (clean(text(s, "namespace")), clean(text(s, "by")));
        let problem = clean(text(s, "problem"));
        o.push(p.warn(&match by.is_empty() {
            true => format!("PATCHED {at}: {problem}"),
            false => {
                let n = number(s, "changes");
                let until = super::show::time(number(s, "until") as u64);
                format!("PATCHED {at}: {n} change{} by {by} until {until}", if n == 1 { "" } else { "s" })
            }
        }));
        if !by.is_empty() && !problem.is_empty() {
            o.push(format!("  it should have ended, and cannot: {problem}"));
        }
        o.push("  kermanich patch list".into());
    }
    let (total, ready, detached) =
        (number(v, "objects.total"), number(v, "objects.ready"), number(v, "objects.detached"));
    let mut line = format!("objects: {ready} of {total} ready");
    if detached > 0 {
        line += &format!(", {detached} detached: they keep running and nothing manages them");
    }
    o.push(line);

    let sources = list(v, "sources");
    if sources.is_empty() {
        o.push("no repository is applied yet".into());
    }
    for s in sources {
        let state = match text(s, "state") {
            "Applied" => p.good("Applied"),
            "" => p.warn("New"),
            other => p.warn(&clean(other)),
        };
        let commit = clean(text(s, "commit").get(..8).unwrap_or("no commit"));
        let seen = clean(text(s, "seen").get(..8).unwrap_or(""));
        let mut line =
            format!("{} {}: {state} {commit}", clean(text(s, "repository")), clean(text(s, "folder")));
        if !seen.is_empty() && seen != commit {
            line += &format!(", newest is {seen}");
        }
        o.push(line);
        for e in list(s, "errors") {
            o.push(format!("  {}:{}: {}", clean(text(e, "file")), number(e, "line"), clean(text(e, "what"))));
        }
        explain(s, &mut o);
    }
    for w in list(v, "waits") {
        let question = w.get("question").and_then(Value::as_bool) == Some(true);
        let object = clean(text(w, "object"));
        o.push(p.warn(&format!(
            "{object} in {}: {} waits for a person",
            clean(text(w, "namespace")),
            clean(text(w, "step"))
        )));
        for l in list(w, "loses").iter().filter_map(Value::as_text) {
            o.push(format!("  {}{}", if question { "" } else { "loses " }, clean(l)));
        }
        let verb = if question { "answer" } else { "approve" };
        o.push(format!("  kermanich {verb} {}", clean(text(w, "id"))));
    }
    for x in list(v, "plans") {
        let plan: String = clean(text(x, "plan")).chars().take(12).collect();
        o.push(p.warn(&format!("{} objects wait with one plan", number(x, "objects"))));
        o.push(format!("  all of them with one signature: kermanich approve --plan {plan}"));
    }
    for x in list(v, "problems") {
        o.push(p.bad(&format!("{} in {}", clean(text(x, "object")), clean(text(x, "namespace")))));
        explain(x, &mut o);
    }
    for x in list(v, "later") {
        let (object, at) = (clean(text(x, "object")), clean(text(x, "namespace")));
        o.push(p.warn(&format!("{object} in {at}: a change waits")));
        explain(x, &mut o);
    }
    for a in list(v, "alerts") {
        let line = format!("alert: {}", clean(text(a, "text")));
        let urgent = a.get("urgent").and_then(Value::as_bool) == Some(true);
        o.push(if urgent { p.bad(&line) } else { p.warn(&line) });
        o.push(format!("  next: {}", clean(text(a, "next"))));
    }
    o.extend(list(v, "notes").iter().filter_map(Value::as_text).map(|n| format!("note: {}", clean(n))));
    o.join("\n") + "\n"
}
fn explain(v: &Value, o: &mut Vec<String>) {
    if !text(v, "text").is_empty() {
        o.push(format!("  {}", clean(text(v, "text"))));
    }
    if !text(v, "fix").is_empty() {
        o.push(format!("  next: {}", clean(text(v, "fix"))));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn says_what_the_end_to_end_test_looks_for() {
        let j = serde_json::json!({
            "installation": "e2e", "revision": 7, "settled": false, "node": {"name": "n", "connected": true},
            "objects": {"total": 3, "ready": 1, "detached": 1},
            "sources": [{"repository": "file:///srv/shop.git", "folder": "targets/dev", "state": "Held",
                "commit": "1".repeat(40), "seen": "2".repeat(40), "text": "a file cannot be read",
                "errors": [{"file": "targets/dev/bad.yaml", "line": 1, "what": "not \u{1b}[31mYAML"}]}],
            "waits": [{"id": "op-7f3a", "object": "Postgres/orders", "namespace": "/shop", "step": "delete",
                "loses": ["all data"]}, {"id": "q-1", "object": "Volume/a", "namespace": "/shop",
                "step": "DataMissing", "loses": ["its disk is gone"], "question": true}],
            "plans": [{"plan": "3f9a1c2b7d8e9f00", "objects": 12}],
        });
        let t = print(&Value::from_json(&j), &Paint(false));
        for want in [
            "targets/dev/bad.yaml:1: ",
            "kermanich approve op-7f3a\n",
            "kermanich answer q-1\n",
            "12 objects wait with one plan\n  all of them with one signature: kermanich approve --plan 3f9a1c2b7d8e\n",
            "1 detached",
            "newest is 22222222",
        ] {
            assert!(t.contains(want), "{want} not in {t}");
        }
        assert!(!t.contains('\u{1b}'), "text from a repository must not control the terminal");
        print(&Value::Null, &Paint(true));
    }
}
