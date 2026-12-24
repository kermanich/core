//! What may be written while programs from before can still come back (`core/spec4.md`, section 14).
//!
//! `known.txt` holds what stands in the store of each published state, made from its own types by `compat/run.sh`. A word
//! without a line there needs the newest format. `Tx` asks for every row, the plan for every object, and the link to an
//! older agent for every message, so nobody has to remember it at a place of its own.
use crate::{
    db::{NodeRow, Row, View},
    engines::Engines,
    nodes,
};
use kermanich_model::{Definition, Object, Value, definition::OnChange};
use kermanich_proto::{
    Fault,
    version::{FORMAT, Program},
    words::{self, Known},
};
use kermanich_types::words::{KNOWN, PLACE, of};
use serde::Serialize;
use std::{collections::BTreeSet, sync::LazyLock};

/// What a person hears for each of them.
pub const FINISH: &str = "finish the upgrade first: `kermanich upgrade finish`";

pub fn rows() -> &'static Known {
    static ALL: LazyLock<Known> = LazyLock::new(|| Known::read(include_str!("known.txt")));
    &ALL
}
pub fn specs() -> &'static Known {
    static ALL: LazyLock<Known> = LazyLock::new(|| Known::read(KNOWN));
    &ALL
}
/// The first word of a row that programs of this format cannot read. A table that they do not have counts too: they would
/// lead and not look at it.
pub fn too_new<T: Serialize + ?Sized>(format: u32, table: &str, t: &T) -> Option<String> {
    if format >= FORMAT {
        return None;
    }
    if rows().needs(table, TABLE) > format {
        return Some(format!("the table {table}"));
    }
    rows().too_new(format, table, t)
}
/// Stands for the table itself in `known.txt`.
pub const TABLE: &str = "*";

/// Whether the store may have this table yet: every program that can still come back knows it.
pub fn table(v: &View, name: &str) -> bool {
    rows().needs(name, TABLE) <= v.format()
}

/// The same for the kind and the spec of an object: the word, and where it stands.
pub fn in_spec(format: u32, kind: &str, spec: &Value) -> Option<(String, String)> {
    if format >= FORMAT {
        return None;
    }
    // A kind of a cloud: its package has a version of its own.
    let d = kermanich_types::all().get(kind)?;
    of(d, spec).into_iter().find(|(w, _)| specs().needs(PLACE, w) > format)
}
/// The same for an object that is written again. What stands in the store already does no new harm, and an object that
/// nobody can write any more would be worse.
pub fn added(format: u32, old: Option<&Object>, new: &Object) -> Option<String> {
    if format >= FORMAT {
        return None;
    }
    let d = kermanich_types::all().get(&new.kind)?;
    let had: BTreeSet<String> = old.into_iter().flat_map(|o| of(d, &o.spec)).map(|w| w.0).collect();
    of(d, &new.spec).into_iter().map(|w| w.0).find(|w| specs().needs(PLACE, w) > format && !had.contains(w))
}
/// `pod.processors`, which an engine writes for an image of its own, is only a hint. It is left out as long as programs
/// from before can come back, because they would not read the whole pod. A part that is there without it gets it with
/// its next version and not before: the hint alone would be a new version, and the only copy of a database would start
/// again. It has found its machine already.
pub fn without_hint(d: &Definition, format: u32, old: Option<&Object>, spec: &mut Value) {
    let there = |o: &Object| o.spec.get("pod.processors").is_some_and(|p| *p != Value::Null);
    if old.is_some_and(there) {
        return;
    }
    let mut out = spec.clone();
    if let Value::Map(m) = &mut out
        && let Some(Value::Map(pod)) = m.get_mut("pod")
    {
        pod.remove("processors");
    }
    let begins = |o: &Object| d.changes(&o.spec, &out).iter().any(|c| c.on_change == OnChange::NewVersion);
    if format < 3 || old.is_some_and(|o| !begins(o)) {
        *spec = out;
    }
}
/// Why this object cannot be in a plan yet, with the path in it.
pub fn refused(v: &View, o: &Object) -> Option<(String, &'static str)> {
    // An engine of format 2 reads this word and does the work only in tests: it knows nothing of the backups of such a
    // database. One that is there already stays as it is.
    let real = |o: &Object| o.kind == "Postgres" && o.spec.get("class") == Some(&"production".into());
    let before = || v.named(&o.namespace, &o.label()).is_some_and(|b| real(&b));
    if v.format() < 3 && real(o) && !before() {
        return Some(("spec.class".into(), FINISH));
    }
    // Programs from before take this only with `class: aws`. Otherwise they would never delete the key.
    let own = |o: &Object| !crate::builtin::aws::is_class(o) && o.spec.get("certificate.from").is_some();
    if o.kind == "Domain" && own(o) && !table(v, crate::builtin::certificate::OrdersRow::TABLE) {
        return Some(("spec.certificate".into(), FINISH));
    }
    // A new word inside of a text.
    let backup = || crate::builtin::volume::source(&o.spec).is_some_and(|s| s.is_ok_and(|s| s.backup));
    if v.format() < 3 && o.kind == "Volume" && backup() {
        return Some(("spec.from".into(), FINISH));
    }
    in_spec(v.format(), &o.kind, &o.spec).map(|(_, path)| (path, FINISH))
}
/// Machines and engines whose programs cannot read `FORMAT`, or have not said it. Version and release say nothing about
/// it: the programs of two published states can have the same ones.
pub async fn behind(v: &View, engines: &Engines) -> Vec<String> {
    let mut no = vec![];
    // By the list of machines: one whose agent has never ended its greeting has no `NodeRow`, and that is no yes.
    // `dead` is only what a person has confirmed, never a silence.
    for m in nodes::machines(v).into_iter().filter(|m| m.dead.is_none()) {
        let who = format!("the agent of {}", m.name);
        match v.row::<NodeRow>(m.node.as_str()).map(|n| n.hello.program) {
            Some(p) if p.format >= FORMAT => {}
            Some(p) => no.push(reads(&who, &p)),
            None => no.push(format!("{who} has not said yet what it reads")),
        }
    }
    for (publisher, r) in engines.installed() {
        match r.manifest().await {
            Ok(m) if m.program.format >= FORMAT => {}
            Ok(m) => no.push(reads(&format!("the engine {publisher}"), &m.program)),
            Err(f) => no.push(format!(
                "the engine {publisher} does not answer, so nobody knows what it reads: {}",
                f.text
            )),
        }
    }
    no
}
/// What a person reads about one that is behind.
pub fn reads(who: &str, p: &Program) -> String {
    format!("{who} reads formats up to {}, and not {FORMAT} ({})", p.format, p.name)
}
/// For an order that is no object: cores that read less than the format `since` do not know `what`. That is the number
/// that it came with, and not `FORMAT`: otherwise the next new format would take away from people what they have. It may
/// be written here before `FORMAT` is raised to it.
pub fn ready(v: &View, since: u32, what: &str) -> Result<(), Fault> {
    if v.format() >= since.min(FORMAT) {
        return Ok(());
    }
    let text = format!("programs from before the upgrade can still come back, and they do not know {what}");
    Err(Fault::new("UpgradeNotFinished", text).fix(FINISH))
}
/// For `status`: what the core has left for later, because of `WriteError::TooNew` or `Db::waits`.
pub fn note(v: &View, waits: &BTreeSet<String>) -> Option<String> {
    let all: Vec<&str> = waits.iter().map(String::as_str).collect();
    let text = || {
        format!(
            "the upgrade is not finished, and until then this waits: {}. When all is well: `kermanich upgrade finish`",
            all.join(", ")
        )
    };
    (v.format() < FORMAT && !all.is_empty()).then(text)
}
/// Whether this operation is one that programs from before do not have.
pub fn operation(v: &View, kind: &str, name: &str) -> bool {
    let old = v.format() < FORMAT && kermanich_types::all().contains_key(kind);
    old && specs().needs(PLACE, &format!("{kind}!{name}")) > v.format()
}
/// The first word in a message that this program cannot read.
pub fn unreadable<T: Serialize>(by: &Program, place: &str, t: &T) -> Option<String> {
    words::messages().too_new(by.format, place, t)
}

/// Keeps one row of each sort that a test writes, for programs from before to read: `compat/run.sh`.
#[cfg(test)]
pub fn written(table: &str, bytes: &[u8], words: &BTreeSet<String>) {
    static SEEN: LazyLock<std::sync::Mutex<BTreeSet<String>>> = LazyLock::new(Default::default);
    let Some(to) = std::env::var_os("KERM_TEST_WRITTEN") else { return };
    // The same words can stand in different fields, so there is one for each of the first hundred lengths too.
    let sort = format!("{table} {words:?} {}", bytes.len() / 64 % 100);
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    if seen.insert(sort) {
        let to = std::path::Path::new(&to).join(table);
        std::fs::create_dir_all(&to).unwrap();
        std::fs::write(to.join(format!("{}.cbor", seen.len())), bytes).unwrap();
    }
}
