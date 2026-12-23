//! Power: what follows when machines run on a battery, and their end in order when it is nearly empty.
//! node/spec9-care.md, part 3.
//!
//! Prior art: Kubernetes docs `49972e7ce628` (`node-shutdown.md`: phases, each with its time) and NUT `425175de1641`
//! (`clients/upsmon.c`: no way back). Different: the phases go over all machines behind one UPS, so that a program
//! on one machine ends before the database on another one.
use super::{ME, Upkeep, facts};
use crate::{
    db::{NodeRow, Row, Tx, View},
    nodes::MachineRow,
};
use kermanich_model::{Id, Value};
use kermanich_proto::care::{Care, CareOrder, DownStep, LOOKED_AFTER, Power, PowerIs};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The most that one step takes. Copies that need longer are killed by then.
const STEP_MS: u64 = 65_000;
/// Machines without a member get so long before the members switch off.
const LAST_MS: u64 = 90_000;
pub(super) const EVERY_MS: u64 = 2_000;
/// So long after the last word of a machine the end of its UPS is over.
const FORGET_MS: u64 = 10 * 60_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Stage {
    Programs,
    Data,
    /// Machines without a member switch off.
    Machines,
    Members,
}
/// The machines behind one UPS go down.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DownRow {
    #[serde(skip)]
    pub rev: u64,
    pub ups: String,
    pub stage: Stage,
    /// Of this stage.
    pub since: u64,
    pub began: u64,
}
impl Row for DownRow {
    const TABLE: &'static str = "upkeep_down";
    fn key(&self) -> String {
        self.ups.clone()
    }
    fn rev(&mut self) -> &mut u64 {
        &mut self.rev
    }
}

fn power(care: &Option<Box<Care>>) -> Option<&Power> {
    care.as_ref()?.power.as_ref()
}
/// Why the machine takes nothing new. `None` in the outer one: nobody can say, so all stays as it is.
fn dark(p: &Power) -> Option<Option<String>> {
    match (p.is, &p.silent) {
        (PowerIs::Battery | PowerIs::Low, _) => Some(Some(format!("runs on the battery of {}", p.ups))),
        (PowerIs::Mains, None) => Some(None),
        // Only silence, or mains before the silence.
        _ => None,
    }
}

impl Upkeep {
    /// One look. Runs more often than the others, because a battery does not wait.
    pub(super) fn power(&self, v: &View, tx: &mut Tx) {
        let (now, facts) = (self.c.db.world.now(), facts(&self.c));
        let machines: Vec<MachineRow> = v.rows("");
        let said: BTreeMap<&Id, &Power> =
            facts.iter().filter_map(|(i, (c, _))| Some((i, power(c)?))).collect();
        for m in &machines {
            let new = match said.get(&m.node) {
                Some(p) => dark(p),
                // Its setting is gone, so no UPS is known any more.
                None if facts
                    .get(&m.node)
                    .is_some_and(|f| f.0.as_ref().is_some_and(|c| c.hardware.is_some())) =>
                {
                    Some(None)
                }
                None => None,
            };
            if let Some(new) = new.filter(|n| *n != m.battery) {
                let (what, why) = match &new {
                    Some(w) => ("on battery", w.clone()),
                    None => ("on mains", String::new()),
                };
                let detail = [("node", m.name.as_str().into()), ("reason", why.as_str().into())];
                tx.audit(None, what, Value::map(detail));
                tx.put(MachineRow { battery: new, ..m.clone() });
            }
        }

        let mut rows: BTreeMap<String, DownRow> =
            v.rows::<DownRow>("").into_iter().map(|r| (r.ups.clone(), r)).collect();
        for p in said.values().filter(|p| p.is == PowerIs::Low && p.silent.is_none()) {
            rows.entry(p.ups.clone()).or_insert_with(|| {
                tx.audit(None, "power low", Value::map([("ups", p.ups.as_str().into())]));
                DownRow { rev: 0, ups: p.ups.clone(), stage: Stage::Programs, since: now, began: now }
            });
        }
        for (ups, old) in rows {
            let behind: Vec<(&MachineRow, &Power)> = machines
                .iter()
                .filter_map(|m| Some((m, *said.get(&m.node)?)))
                .filter(|(_, p)| p.ups == ups)
                .collect();
            // They have started again, and nobody is going down. A row that stayed would skip steps the next time.
            let falls = |p: &Power| p.is == PowerIs::Low || p.down.is_some();
            let up = !behind.is_empty() && !behind.iter().any(|(_, p)| falls(p));
            if up || (behind.is_empty() && now > old.since + FORGET_MS) {
                if old.rev > 0 {
                    tx.drop_row(old);
                }
                continue;
            }
            let mut r = old.clone();
            let all_have = |step: DownStep| {
                behind.iter().all(|(_, p)| p.down.is_some_and(|d| d.0 > step || d == (step, true)))
            };
            let late = |most: u64| now > r.since + most;
            let next = match r.stage {
                Stage::Programs if all_have(DownStep::Programs) || late(STEP_MS) => Some(Stage::Data),
                Stage::Data if all_have(DownStep::Data) || late(STEP_MS) => Some(Stage::Machines),
                Stage::Machines if behind.iter().all(|(_, p)| p.member) || late(LAST_MS) => {
                    Some(Stage::Members)
                }
                _ => None,
            };
            if let Some(stage) = next {
                (r.stage, r.since) = (stage, now);
            }
            for (m, p) in &behind {
                let step = match r.stage {
                    // One that says it later than the others, or has just started, begins at the beginning.
                    _ if p.down.is_none() => DownStep::Programs,
                    Stage::Programs => DownStep::Programs,
                    Stage::Data => DownStep::Data,
                    Stage::Machines if p.member => DownStep::Data,
                    Stage::Machines | Stage::Members => DownStep::Off,
                };
                // One that started again in the middle of it has not said that its UPS is low.
                if falls(p) && p.down.is_none_or(|d| d.0 <= step) {
                    let row = v.row::<NodeRow>(m.node.as_str());
                    if row.is_some_and(|n| n.hello.features.iter().any(|f| f == LOOKED_AFTER)) {
                        self.c.nodes.care(&m.node, CareOrder::Down { step });
                    }
                }
            }
            if r != old || old.rev == 0 {
                tx.put(r);
            }
        }
    }
    pub(super) async fn watch_power(&self) {
        loop {
            crate::world::sleep_ms(EVERY_MS).await;
            let v = self.c.db.view();
            if v.format() < 2 || crate::backup::held(&v).is_some() {
                continue;
            }
            let mut tx = self.c.db.tx(ME);
            self.power(&v, &mut tx);
            if !tx.is_empty() {
                // The orders are out already: the machines must not wait for a disk.
                let _ = self.c.db.commit(tx).await;
            }
        }
    }
}

/// For `alerts`, for each UPS and not for each machine: name, text, what to do, urgent, and so long nobody is told.
pub fn findings<'a>(
    all: impl Iterator<Item = (&'a str, &'a Power)>,
) -> Vec<(String, String, String, bool, u64)> {
    let mut by: BTreeMap<&str, Vec<(&str, &Power)>> = BTreeMap::new();
    for (name, p) in all {
        by.entry(&p.ups).or_default().push((name, p));
    }
    let mut out = vec![];
    for (ups, them) in by {
        let names = them.iter().map(|x| x.0).collect::<Vec<_>>().join(", ");
        let worst = them.iter().max_by_key(|x| x.1.is).expect("one at least").1;
        let least = them.iter().filter_map(|x| x.1.runtime).min();
        let left = least.map(|s| format!(", {} minutes are left", s / 60)).unwrap_or_default();
        let text = match worst.is {
            PowerIs::Low => {
                Some(format!("{names}: the battery of {ups} is nearly empty, and they switch off in order"))
            }
            PowerIs::Battery => Some(format!("{names}: no mains. They run on the battery of {ups}{left}")),
            _ => None,
        };
        if let Some(t) = text {
            let next = "bring mains back, or switch off what nobody needs".into();
            out.push((format!("ups:{ups}/battery"), t, next, true, 0));
        }
        if let Some(why) = them.iter().find_map(|x| x.1.silent.as_ref()) {
            let t =
                format!("{names}: nobody knows how {ups} is: {why}. Nothing is switched off because of it");
            let dark = worst.is >= PowerIs::Battery;
            let next = "look at upsd and at the cable of the UPS".into();
            out.push((format!("ups:{ups}/silent"), t, next, dark, if dark { 0 } else { 2 * 60_000 }));
        }
    }
    out
}
