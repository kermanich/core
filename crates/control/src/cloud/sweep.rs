//! Once a day: everything in an account that carries our mark, against what the store knows. What
//! nobody knows is reported and never touched.
use super::AccountRow;
use crate::{
    db::{Db, Intent, Row, View},
    engines::Engines,
    world::sleep_ms,
};
use kermanich_model::{Id, Object, Value};
use kermanich_proto::{
    Fault,
    cloud::{InCloud, Look, Place, Role, Stray, Swept, Urgency},
    engine::Found,
};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, sync::Arc};

const EVERY_MS: u64 = 86_400_000;
/// A failed one is tried again after this time.
const AGAIN_MS: u64 = 900_000;
/// How often the times are looked at.
const LOOK_MS: u64 = 300_000;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OutsideRow {
    #[serde(skip)]
    pub rev: u64,
    pub stray: Stray,
}
impl Row for OutsideRow {
    const TABLE: kermanich_store::Table = "outside";
    fn key(&self) -> String {
        format!("{}/{}", self.stray.place, self.stray.what)
    }
    fn rev(&mut self) -> &mut u64 {
        &mut self.rev
    }
}

/// When an account was last read completely, and why the last try failed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SweptRow {
    #[serde(skip)]
    pub rev: u64,
    pub swept: Swept,
}
impl Row for SweptRow {
    const TABLE: kermanich_store::Table = "swept";
    fn key(&self) -> String {
        self.swept.place.to_string()
    }
    fn rev(&mut self) -> &mut u64 {
        &mut self.rev
    }
}

/// The times are in the store, because a leader may stay for less than a day.
pub async fn run(db: Db, engines: Arc<Engines>, installation: String) {
    loop {
        sleep_ms(db.world.spread(LOOK_MS, 20)).await;
        let v = db.view();
        let now = db.world.now();
        for place in places(&v) {
            let last = v.row::<SweptRow>(&place.to_string()).map(|r| r.swept);
            if last.is_none_or(|l| now >= l.at + EVERY_MS && now >= l.tried + AGAIN_MS) {
                look(&db, &engines, &installation, &place).await;
            }
        }
    }
}
/// Looks at every account one time. Says how many places could not be read.
pub async fn once(db: &Db, engines: &Engines, installation: &str) -> usize {
    let mut failed = 0;
    for place in places(&db.view()) {
        failed += usize::from(!look(db, engines, installation, &place).await);
    }
    failed
}
fn places(v: &View) -> BTreeSet<Place> {
    v.rows::<AccountRow>("").into_iter().map(|r| r.place).collect()
}
/// One account, and a note of how it went.
async fn look(db: &Db, engines: &Engines, installation: &str, place: &Place) -> bool {
    let r = sweep(db, engines, installation, place).await;
    let (v, now) = (db.view(), db.world.now());
    let mut row = v.row::<SweptRow>(&place.to_string()).unwrap_or(SweptRow {
        rev: 0,
        swept: Swept { place: place.clone(), at: 0, tried: 0, error: String::new() },
    });
    row.swept.tried = now;
    row.swept.error = r.as_ref().err().map(|f| f.text.clone()).unwrap_or_default();
    if r.is_ok() {
        row.swept.at = now;
    }
    let mut tx = db.tx("core");
    tx.put(row);
    let _ = db.commit(tx).await; // Without the note it only looks again sooner.
    r.is_ok()
}
/// What carries our mark in this account.
async fn marked(
    engines: &Engines,
    installation: &str,
    place: &Place,
    urgency: Urgency,
) -> Result<Vec<Found>, Fault> {
    let b = engines
        .of_cloud(&place.cloud)
        .ok_or_else(|| Fault::new("NoEngine", format!("no engine for {} is installed", place.cloud)))?;
    let mut cloud = InCloud {
        place: place.clone(),
        target: String::new(),
        manage: false,
        correct: false,
        credential: None,
        urgency,
    };
    engines.lend.fill(&mut cloud, Role::Reader, "sweep").await?;
    let look = Look { installation: installation.into(), cloud, kinds: vec![] };
    b.engine.marked(&look).await
}
/// For a person who takes everything down: what is there right now, by the name of the cloud, with its object.
/// Not everything can carry a mark, a record of a zone for example. What we manage and have made or taken over
/// counts too, until its end is proven.
pub async fn left(
    v: &View,
    engines: &Engines,
    installation: &str,
    place: Place,
) -> Result<Vec<(String, Option<String>)>, Fault> {
    let found = marked(engines, installation, &place, Urgency::PersonWaits).await?;
    let object = |f: &Found| known(v, f).then(|| v.object(f.object.as_ref()?)).flatten().map(|o| o.label());
    let mut all: Vec<_> = found.iter().map(|f| (f.summary.clone(), object(f))).collect();
    let marked: BTreeSet<&Id> =
        found.iter().filter(|f| known(v, f)).filter_map(|f| f.object.as_ref()).collect();
    for o in v.objects().filter(|o| !marked.contains(&o.id)) {
        if super::of(v, &o).is_some_and(|c| c.manage && c.place == place)
            && let Some(handle) = v.work(&o.id).handle
        {
            let own = handle.splitn(3, '/').nth(2).unwrap_or(&handle);
            all.push((format!("{} {own}", o.kind), Some(o.label())));
        }
    }
    all.sort();
    all.dedup();
    Ok(all)
}
async fn sweep(db: &Db, engines: &Engines, installation: &str, place: &Place) -> Result<(), Fault> {
    // An error is no empty list: then everything that was known stays known.
    let found = marked(engines, installation, place, Urgency::Sweep).await?;
    let (v, now) = (db.view(), db.world.now());
    let old: Vec<OutsideRow> = v.rows(&format!("{place}/"));
    let mut tx = db.tx("core");
    let mut seen = vec![];
    for f in found.iter().filter(|f| !known(&v, f)) {
        let stray = Stray {
            place: place.clone(),
            what: f.summary.clone(),
            object: f.object.as_ref().map(ToString::to_string).unwrap_or_default(),
            since: now,
        };
        let row = OutsideRow { rev: 0, stray };
        seen.push(row.key());
        if !old.iter().any(|o| o.key() == row.key()) {
            tx.audit(
                None,
                "found a stray",
                Value::map([("what", f.summary.as_str().into()), ("place", place.to_string().into())]),
            );
            tx.put(row);
        }
    }
    old.into_iter().filter(|o| !seen.contains(&o.key())).for_each(|o| tx.drop_row(o));
    if !tx.is_empty() {
        db.commit(tx).await.map_err(|e| Fault::new("NotWritten", e.to_string()))?;
    }
    Ok(())
}
/// The object in the mark exists and means this very thing, or is busy making it.
fn known(v: &View, f: &Found) -> bool {
    let Some(o) = f.object.as_ref().and_then(|id| v.object(id)) else { return false };
    if v.row::<Intent>(o.id.as_str()).is_some() {
        return true;
    }
    let Some(handle) = v.work(&o.id).handle else { return false };
    handle == f.handle || same(&handle, &f.summary) || mentions(&o, &f.summary)
}
/// Lists give full names, and handles often end with the short one.
fn same(handle: &str, full: &str) -> bool {
    let short = handle.splitn(3, '/').nth(2).unwrap_or(handle);
    let tail = |s: &str| s.rsplit([':', '/']).next().unwrap_or_default().to_owned();
    !short.is_empty()
        && (full == short
            || full.ends_with(&format!(":{short}"))
            || full.ends_with(&format!("/{short}"))
            || short.starts_with("https://") && tail(short) == tail(full))
}
fn mentions(o: &Object, full: &str) -> bool {
    fn within(v: &Value, t: &str) -> bool {
        match v {
            Value::Text(x) => x == t,
            Value::List(l) => l.iter().any(|x| within(x, t)),
            Value::Map(m) => m.values().any(|x| within(x, t)),
            _ => false,
        }
    }
    within(&o.status, full) || within(&o.engine_state, full)
}
