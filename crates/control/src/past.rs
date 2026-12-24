//! Databases that were deleted, and whose backups can still be read, because one of their keys is there
//! (`postgres/spec5.md`, section 7).
//!
//! Prior art: CloudNativePG 1.31.0, `docs/src/recovery.md`. There a new cluster begins with the store of one that is
//! gone, too, and never writes into its place. But a person has to have kept the place and the secrets, and here the core
//! writes them down when the database goes.
use crate::{
    builtin::cron::rfc3339,
    db::{Row, Tx, View},
};
use kermanich_model::{Id, Loss, Object, State, Value};
use kermanich_proto::secrets::VersionRef;
use serde::{Deserialize, Serialize};

/// The step of a new database that a person has to sign.
pub const STEP: &str = "read-deleted-database";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PastRow {
    #[serde(skip)]
    pub rev: u64,
    pub id: Id,
    /// In the words of a person: `/shop/Postgres/orders`.
    pub name: String,
    /// The namespace that it was in, and `made_at` of that one.
    pub namespace: Id,
    pub space: u64,
    /// When that one was made, and since when it is gone, in milliseconds. 0: not known, or not gone.
    #[serde(default)]
    pub space_since: u64,
    #[serde(default)]
    pub space_gone: u64,
    /// A later namespace that may read it as well, because an owner of the installation has said so.
    #[serde(default)]
    pub heir: Option<(Id, u64)>,
    /// The number that PostgreSQL gave it. Without it no restore can begin.
    pub system: String,
    /// `backup.to`. It names logins and holds none.
    pub to: Value,
    pub folders: Vec<PastFolder>,
    /// Milliseconds.
    pub deleted: u64,
    /// Who has signed that. Empty: nobody had to.
    #[serde(default)]
    pub by: Vec<String>,
    /// New databases for which somebody has signed.
    #[serde(default)]
    pub open: Vec<Id>,
}
/// Moments in seconds. The last one is what the core heard last: more can have arrived after that.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PastFolder {
    pub number: i64,
    pub since: Option<i64>,
    pub first: i64,
    pub last: i64,
    /// Nobody has noted a backup in it. After a restore of the control plane this proves nothing: the state may be from
    /// before the first one. Then `first` is only a moment before which there can be none.
    #[serde(default)]
    pub unknown: bool,
    pub key: VersionRef,
}
impl Row for PastRow {
    const TABLE: &'static str = "past_databases";
    fn key(&self) -> String {
        self.id.to_string()
    }
    fn rev(&mut self) -> &mut u64 {
        &mut self.rev
    }
}
impl PastRow {
    pub fn first(&self) -> i64 {
        self.folders.iter().map(|f| f.first).min().unwrap_or(0)
    }
    pub fn last(&self) -> i64 {
        self.folders.iter().map(|f| f.last).max().unwrap_or(0)
    }
    /// The moments, for people.
    pub fn reach(&self) -> String {
        let known = || self.folders.iter().filter(|f| !f.unknown);
        let (Some(first), Some(last)) = (known().map(|f| f.first).min(), known().map(|f| f.last).max())
        else {
            return "moments that nobody has noted".into();
        };
        let more =
            if known().count() < self.folders.len() { ", and maybe further in a newer folder" } else { "" };
        format!("from {} until at least {}{more}", second(first), second(last))
    }
}
fn second(t: i64) -> String {
    rfc3339(u64::try_from(t).unwrap_or(0) * 1000)
}
fn milli(t: u64) -> String {
    rfc3339(t / 1000 * 1000)
}
fn text<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k).and_then(Value::as_text).filter(|t| !t.is_empty())
}

/// The folders of its backups whose keys are still there. An entry that cannot be read is no folder without a key: then
/// there is no list at all, and the object stays until somebody understands it.
fn folders(v: &View, o: &Object) -> Result<Vec<PastFolder>, String> {
    let all = o.engine_state.get("backups").and_then(Value::as_list);
    let all = all.ok_or("the list of the folders of its backups cannot be read")?;
    let bad = |i: usize| format!("entry {} in the list of the folders of its backups cannot be read", i + 1);
    let mut out = vec![];
    for (i, f) in all.iter().enumerate() {
        let int = |k: &str| match f.get(k) {
            None | Some(Value::Null) => Ok(None),
            Some(x) => x.as_int().map(Some).ok_or_else(|| bad(i)),
        };
        let (since, noted, last) = (int("since")?, int("first")?, int("last")?);
        let number = int("number")?.ok_or_else(|| bad(i))?;
        let name = text(f, "key").ok_or_else(|| bad(i))?;
        // Somebody has signed this key away already, or it never got a value.
        let Some(key) = v.named(&o.namespace, &format!("Secret/{name}")) else { continue };
        let version = crate::courier::version(&key);
        if version > 0 {
            let first = noted.or_else(|| Some(since? / 1000)).unwrap_or(0);
            out.push(PastFolder {
                number,
                since,
                first,
                last: last.unwrap_or(first),
                unknown: noted.is_none(),
                key: crate::builtin::secret::what(&key, version),
            });
        }
    }
    Ok(out)
}
/// Goes with the very write that takes the object away. An error: it cannot go yet, and why.
pub fn keep(v: &View, tx: &mut Tx, o: &Object) -> Result<(), String> {
    let to = o.spec.get("backup.to").filter(|t| **t != Value::Null);
    let (Some(to), Some(system)) = (to, text(&o.engine_state, "system")) else { return Ok(()) };
    if o.kind != "Postgres" {
        return Ok(());
    }
    let folders = folders(v, o)?;
    if folders.is_empty() {
        return Ok(());
    }
    let space = v.namespace(&o.namespace);
    let mut by: Vec<String> = v.operations(&o.id).into_iter().flat_map(|op| op.signed_by).collect();
    by.sort();
    by.dedup();
    let row = PastRow {
        rev: 0,
        id: o.id.clone(),
        name: format!("{}/{}", v.path(&o.namespace).trim_end_matches('/'), o.label()),
        namespace: o.namespace.clone(),
        space: space.as_ref().map_or(0, |n| n.made_at),
        space_since: space.map_or(0, |n| n.since),
        space_gone: 0,
        heir: None,
        system: system.into(),
        to: to.clone(),
        folders,
        deleted: tx.now,
        by,
        open: vec![],
    };
    let detail = [("id", row.id.as_str().into()), ("moments", row.reach().into())];
    tx.audit(Some(o), "a deleted database can be brought back", Value::map(detail));
    tx.put(row);
    Ok(())
}
fn with_key(v: &View, key: &Id) -> Vec<PastRow> {
    let mut all = v.rows::<PastRow>("");
    all.retain(|r| r.folders.iter().any(|f| f.key.secret == *key));
    all
}
pub fn has_key(v: &View, key: &Id) -> bool {
    !with_key(v, key).is_empty()
}
/// Why the key of backups cannot go now.
pub fn needs(v: &View, key: &Object) -> Option<String> {
    // Before the record is there, nobody could say what goes with the key.
    let parent = key.owner.as_ref().filter(|_| key.spec.get("loses").is_some()).and_then(|p| v.object(p));
    if let Some(p) = parent.filter(|p| p.kind == "Postgres" && p.state == State::Retiring) {
        return Some(p.label());
    }
    if with_key(v, &key.id).is_empty() {
        return None;
    }
    // Somebody has signed for a new one that still needs it, and its own `Secret` may not be there yet.
    let begins = |id: &Id| v.object(id).filter(|o| o.engine_state.get("system").is_none()).map(|o| o.label());
    if let Some(l) = with_key(v, &key.id).iter().flat_map(|r| &r.open).find_map(begins) {
        return Some(l);
    }
    let reads = |x: &Object| crate::courier::reference(x).is_some_and(|r| r.secret == key.id);
    v.of_kind("Secret").into_iter().find(|x| x.id != key.id && reads(x)).map(|x| x.label())
}
/// What a person hears before the key goes.
pub fn farewell(v: &View, key: &Id) -> Option<String> {
    let r = with_key(v, key).pop()?;
    let f = r.folders.iter().find(|f| f.key.secret == *key)?;
    let moments = match f.unknown {
        true => "of which nobody has noted the moments, and there may be none".to_owned(),
        false => format!("from {} until at least {}", second(f.first), second(f.last)),
    };
    let what = format!(
        "backups of the deleted database {} ({}), {moments}, in every place that its `backup.to` has ever named",
        r.name, r.id
    );
    Some(match r.folders.len() {
        1 => format!("all {what}. This is the last key: nobody can ever bring this database back afterwards"),
        n => format!("the {what}. {} other keys of it stay", n - 1),
    })
}
/// The key is destroyed. The record goes with the last one, and the audit log keeps what that was.
pub fn key_gone(v: &View, tx: &mut Tx, key: &Object) {
    let mut by: Vec<String> = v.operations(&key.id).into_iter().flat_map(|op| op.signed_by).collect();
    by.sort();
    by.dedup();
    for mut r in with_key(v, &key.id) {
        let detail = [
            ("database", Value::text(r.name.clone())),
            ("id", r.id.as_str().into()),
            ("deleted", milli(r.deleted).into()),
            ("moments", r.reach().into()),
            ("signed by", by.join(", ").into()),
        ];
        r.folders.retain(|f| f.key.secret != key.id);
        if r.folders.is_empty() {
            tx.audit(None, "a deleted database can never be brought back", Value::map(detail));
            tx.drop_row(r);
        } else {
            tx.audit(None, "one key of a deleted database is gone", Value::map(detail));
            tx.put(r);
        }
    }
}

/// Whether this namespace may read it: the same one, or the one that got it. A name alone opens nothing.
fn may(v: &View, namespace: &Id, r: &PastRow) -> bool {
    let Some(n) = v.namespace(namespace).filter(|n| !n.leaving && n.made_at != 0) else { return false };
    let me = (n.id, n.made_at);
    (r.namespace.clone(), r.space) == me || r.heir.as_ref() == Some(&me)
}
/// `Postgres/<ID>` of one that was deleted.
pub fn find(v: &View, namespace: &Id, label: &str) -> Option<PastRow> {
    let id = Id::parse(label.strip_prefix("Postgres/")?)?;
    v.row::<PastRow>(id.as_str()).filter(|r| may(v, namespace, r))
}
/// Those that had this name here, the last one first.
pub fn named(v: &View, namespace: &Id, label: &str) -> Vec<PastRow> {
    let mut all = v.rows::<PastRow>("");
    all.retain(|r| r.name.ends_with(&format!("/{label}")) && may(v, namespace, r));
    all.sort_by_key(|r| std::cmp::Reverse(r.deleted));
    all
}
/// As the engine sees it: like the one that was there, and it agrees.
pub fn object(r: &PastRow, o: &Object) -> Object {
    // One that may be empty is chosen only if there is no other. The restore itself looks into the folder.
    let some = r.folders.iter().any(|f| !f.unknown);
    let folder = |f: &PastFolder| {
        let first = (!f.unknown || !some).then_some(f.first);
        let all = [("number", Some(f.number)), ("since", f.since), ("first", first)];
        Value::map(all.into_iter().filter_map(|(k, v)| Some((k, Value::Int(v?)))))
    };
    let agrees = Value::map([("to", Value::text(o.label())), ("role", "restore".into())]);
    let gaps = r.folders.iter().skip(1).filter_map(|f| {
        Some(Value::map([("from", Value::Int(f.since? / 1000)), ("to", Value::Int(f.first))]))
    });
    let backup = Value::map([("from", Value::Int(r.first())), ("gaps", Value::List(gaps.collect()))]);
    Object {
        id: r.id.clone(),
        name: r.name.rsplit('/').next().unwrap_or_default().into(),
        namespace: r.namespace.clone(),
        state: State::Retiring,
        owner: None,
        conditions: vec![],
        spec: Value::map([
            ("class", Value::text("production")),
            ("access", Value::List(vec![agrees])),
            ("backup", Value::map([("to", r.to.clone())])),
        ]),
        engine_state: Value::map([
            ("system", Value::text(r.system.clone())),
            ("past", true.into()),
            ("backups", Value::List(r.folders.iter().map(folder).collect())),
        ]),
        status: Value::map([("backup", backup)]),
        ..o.clone()
    }
}
/// A new one that begins with a deleted one, for which nobody has signed yet.
pub fn asks(v: &View, o: &Object) -> Option<(PastRow, Loss, String)> {
    let label = crate::origin::source(o).filter(|_| o.engine_state.get("system").is_none())?;
    if v.named(&o.namespace, label).is_some() {
        return None;
    }
    let r = find(v, &o.namespace, label).filter(|r| !r.open.contains(&o.id))?;
    let what = format!(
        "nothing. But {} gets everything that was in {} ({}). It was deleted on {}, and its backups reach {}",
        o.label(),
        r.name,
        r.id,
        milli(r.deleted),
        r.reach()
    );
    let why = format!("{} is deleted, so nobody is left who could agree to this", r.name);
    Some((r, Loss::Named(what), why))
}
pub fn open(v: &View, tx: &mut Tx, o: &Object, mut r: PastRow) {
    let by: Vec<String> =
        v.operations(&o.id).into_iter().filter(|op| op.step == STEP).flat_map(|op| op.signed_by).collect();
    let detail = [
        ("database", Value::text(r.name.clone())),
        ("id", r.id.as_str().into()),
        ("signed by", by.join(", ").into()),
    ];
    tx.audit(Some(o), "may read a deleted database", Value::map(detail));
    // Those that are gone need it no more.
    r.open.retain(|i| v.object(i).is_some());
    r.open.push(o.id.clone());
    tx.put(r);
}
/// The value of a part of `o` that is the key of a deleted one: `Secret/again-pg-source-<part of its ID>-2`.
pub fn key_for(v: &View, o: &Object, name: &str) -> Option<Result<VersionRef, String>> {
    let (id, number) = name.split_once("-pg-source-")?.1.split_once('-')?;
    let number = number.parse::<i64>().ok().filter(|_| id == o.id.short())?;
    let label = crate::origin::source(o).filter(|_| o.kind == "Postgres")?;
    let r = find(v, &o.namespace, label).filter(|r| r.open.contains(&o.id));
    let key = r.and_then(|r| r.folders.into_iter().find(|f| f.number == number)).map(|f| f.key);
    Some(
        key.ok_or_else(|| format!("{label} is not there any more, or nobody has signed that it may be read")),
    )
}
/// For `kermanich status`.
pub fn notes(v: &View) -> Vec<String> {
    let mut all = v.rows::<PastRow>("");
    all.sort_by_key(|r| std::cmp::Reverse(r.deleted));
    let one = |r: &PastRow| format!("{} ({}, {})", r.name, r.id, r.reach());
    let some: Vec<String> = all.iter().take(3).map(one).collect();
    let more = if all.len() > 3 { format!(", and {} more", all.len() - 3) } else { String::new() };
    match all.len() {
        0 => vec![],
        n => vec![format!(
            "{n} deleted database{} can still be brought back, as long as its key stays: {}{more}",
            if n == 1 { "" } else { "s" },
            some.join(", ")
        )],
    }
}
/// Those of a namespace that had this name and is gone, and that nobody else has got.
pub fn orphans(v: &View, path: &str) -> Vec<PastRow> {
    let start = format!("{}/", path.trim_end_matches('/'));
    let lives = |id: &Id, made: u64| v.namespace(id).is_some_and(|n| n.made_at == made && !n.leaving);
    let mut all = v.rows::<PastRow>("");
    all.retain(|r| {
        r.name.strip_prefix(&start).is_some_and(|l| l.matches('/').count() == 1)
            && r.space != 0
            && !lives(&r.namespace, r.space)
            && !r.heir.as_ref().is_some_and(|(id, made)| lives(id, *made))
    });
    all
}
/// Notes when their namespaces went, for the question of `kermanich backup adopt`.
pub fn note(v: &View, tx: &mut Tx) {
    for r in v.rows::<PastRow>("") {
        let there = v.namespace(&r.namespace).is_some_and(|n| n.made_at == r.space);
        if !there && r.space_gone == 0 {
            tx.put(PastRow { space_gone: tx.now, ..r });
        }
    }
}
