//! Objects in a few words, and what changes about them. Reads the store and writes nothing.
use crate::db::{Db, OpKind, OpRow, View};
use kermanich_model::{Answer, Id, Object, Value};
use kermanich_proto::{
    Fault,
    client::{Brief, Changes, Reply},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};
use tokio::sync::mpsc;

/// Changes within this time go out together.
const TOGETHER: Duration = Duration::from_millis(250);
const AT_ONCE: usize = 1000;

pub fn brief(v: &View, o: &Object, waits: bool) -> Brief {
    let copies = v.copies(&o.id);
    let here = || copies.iter().filter(|c| !c.is_over());
    let wanted = o.spec.get("copies").and_then(Value::as_int).and_then(|n| u32::try_from(n).ok());
    let c = o.condition("Ready");
    let text = |f: fn(&kermanich_model::Condition) -> &String| c.map_or_else(String::new, |c| f(c).clone());
    let uses: BTreeSet<String> = crate::refs::uses(&o.kind, &o.spec).into_iter().map(|u| u.1).collect();
    Brief {
        id: o.id.clone(),
        namespace: v.path(&o.namespace),
        kind: o.kind.clone(),
        name: o.name.clone(),
        state: o.state,
        ready: c.map_or(Answer::Unknown, |c| c.answer),
        reason: text(|c| &c.reason),
        text: text(|c| &c.text),
        since: c.map_or(0, |c| c.since),
        owner: o.owner.clone(),
        children: v.child_ids(&o.id),
        uses: uses.into_iter().collect(),
        target: o.origin.target.clone(),
        commit: o.origin.commit.clone(),
        version: o.status.get("version").and_then(Value::as_text).unwrap_or_default().into(),
        copies: wanted.map(|w| (copies.iter().filter(|c| c.serves()).count() as u32, w)),
        restarts: here().map(|c| c.restarts).sum(),
        created: o.created,
        waits,
    }
}
/// Operations that wait for a person, and their objects.
fn waiting(v: &View) -> BTreeMap<String, Id> {
    let open =
        |o: &OpRow| matches!(o.kind, OpKind::Permit { at: None } | OpKind::Question { answer: None, .. });
    v.rows::<OpRow>("").into_iter().filter(open).map(|o| (o.id, o.object)).collect()
}

/// Returns when the caller has left.
pub async fn watch(db: &Db, to: &mpsc::Sender<Reply>) -> Result<Reply, Fault> {
    let left = || Fault::new("Interrupted", "nobody listens any more");
    loop {
        let v = db.view();
        let mut news = match db.store().watch(v.revision()) {
            Ok(w) => w,
            Err(_) => continue, // Many writes came in between. The next picture is newer.
        };
        let mut open = waiting(&v);
        let mut first = true;
        let all = v.all_objects();
        let mut parts = all.chunks(AT_ONCE).peekable();
        loop {
            let asks: BTreeSet<&Id> = open.values().collect();
            let part = parts.next().unwrap_or_default();
            let c = Changes {
                revision: v.revision(),
                restart: first,
                more: parts.peek().is_some(),
                objects: part.iter().map(|o| brief(&v, o, asks.contains(&o.id))).collect(),
                gone: vec![],
            };
            let more = c.more;
            to.send(Reply::Changes(c)).await.map_err(|_| left())?;
            first = false;
            if !more {
                break;
            }
        }
        drop(all);

        while let Some(c) = news.recv().await {
            tokio::time::sleep(TOGETHER).await;
            let mut writes = vec![c.writes];
            while let Ok(c) = news.try_recv() {
                writes.push(c.writes);
            }
            let v = db.view();
            let (mut ids, mut asked, mut renamed) = (BTreeSet::new(), false, false);
            for w in writes.iter().flat_map(|w| w.iter()) {
                let k = w.key();
                match k.table.as_str() {
                    "objects" | "by_owner" | "copies" => {
                        ids.extend(k.key.split('/').next().and_then(Id::parse));
                    }
                    "operations" => asked = true,
                    "namespaces" => renamed = true,
                    _ => {}
                }
            }
            if renamed {
                break; // Every object shows the path of its namespace.
            }
            if asked {
                let new = waiting(&v);
                let one = |a: &BTreeMap<String, Id>, b: &BTreeMap<String, Id>| -> Vec<Id> {
                    a.iter().filter(|(k, _)| !b.contains_key(*k)).map(|(_, o)| o.clone()).collect()
                };
                ids.extend(one(&open, &new));
                ids.extend(one(&new, &open));
                open = new;
            }
            if ids.is_empty() {
                continue;
            }
            let asks: BTreeSet<&Id> = open.values().collect();
            let mut c = Changes { revision: v.revision(), ..Changes::default() };
            for id in ids {
                match v.object(&id) {
                    Some(o) => c.objects.push(brief(&v, &o, asks.contains(&id))),
                    None => c.gone.push(id),
                }
            }
            to.send(Reply::Changes(c)).await.map_err(|_| left())?;
        }
        // Too far behind, or new names: everything again.
    }
}
