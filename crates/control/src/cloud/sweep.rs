//! Once a day: everything in an account that carries our mark, against what the store knows. What
//! nobody knows is reported and never touched.
use super::AccountRow;
use crate::{
    db::{Db, Intent, Row, View},
    engines::Engines,
    world::sleep_ms,
};
use kermanich_model::{Object, Value};
use kermanich_proto::{
    cloud::{InCloud, Look, Place, Role, Stray, Urgency},
    engine::Found,
};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, sync::Arc};

const EVERY_MS: u64 = 86_400_000;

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

pub async fn run(db: Db, engines: Arc<Engines>, installation: String) {
    loop {
        sleep_ms(db.world.spread(EVERY_MS, 10)).await;
        once(&db, &engines, &installation).await;
    }
}
/// Looks at every account one time. Says how many places could not be read.
pub async fn once(db: &Db, engines: &Engines, installation: &str) -> usize {
    let rows: Vec<AccountRow> = db.view().rows("");
    let places: BTreeSet<Place> = rows.into_iter().map(|r| r.place).collect();
    let mut failed = 0;
    for place in places {
        let Some(b) = engines.of_cloud(&place.cloud) else { continue };
        let mut cloud = InCloud {
            place: place.clone(),
            target: String::new(),
            manage: false,
            correct: false,
            credential: None,
            urgency: Urgency::Sweep,
        };
        if engines.lend.fill(&mut cloud, Role::Reader, "sweep").await.is_err() {
            failed += 1;
            continue;
        }
        let look = Look { installation: installation.into(), cloud, kinds: vec![] };
        // An error is no empty list: then everything that was known stays known.
        let Ok(found) = b.engine.marked(&look).await else {
            failed += 1;
            continue;
        };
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
            let _ = db.commit(tx).await; // The next sweep finds it again.
        }
    }
    failed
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
