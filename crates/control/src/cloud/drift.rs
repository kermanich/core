//! Differences that nobody ordered: what was found, since when, and how often it was put right.
use super::AccountRow;
use crate::{
    db::{Row, View},
    engines::Backend,
};
use kermanich_model::{Answer, Condition, Id, Object, Value};
use kermanich_proto::{
    Fault,
    cloud::{Drift, OnDrift},
    engine::{Effect, Next, Step, Subject},
};
use serde::{Deserialize, Serialize};

const DAY_MS: u64 = 86_400_000;
/// The same field, put right this often within a day: two systems are fighting.
const FIGHT: usize = 5;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DriftRow {
    #[serde(skip)]
    pub rev: u64,
    pub object: Id,
    pub found: Vec<Drift>,
    /// Paths that were put right, and when.
    pub corrected: Vec<(String, u64)>,
    /// What the call that begins now puts right. It goes into the intent, and counts when it is done.
    #[serde(skip)]
    pub corrects: Vec<String>,
}
impl Row for DriftRow {
    const TABLE: kermanich_store::Table = "drift";
    fn key(&self) -> String {
        self.object.to_string()
    }
    fn rev(&mut self) -> &mut u64 {
        &mut self.rev
    }
}
impl DriftRow {
    pub fn load(v: &View, o: &Id) -> DriftRow {
        v.row(o.as_str()).unwrap_or(DriftRow {
            rev: 0,
            object: o.clone(),
            found: vec![],
            corrected: vec![],
            corrects: vec![],
        })
    }
    pub fn is_empty(&self) -> bool {
        self.found.is_empty() && self.corrected.is_empty()
    }
    fn fights(&self, path: &str) -> bool {
        self.corrected.iter().filter(|(p, _)| p == path).count() >= FIGHT
    }
}

/// Takes note of the differences, and asks the engine again if they may be put right.
pub async fn act(
    v: &View,
    b: &Backend,
    s: &Subject,
    o: &mut Object,
    row: &mut DriftRow,
    mut next: Next,
    now: u64,
) -> Result<Next, Fault> {
    row.corrected.retain(|(_, at)| now < at + DAY_MS);
    let account: Option<AccountRow> = o.origin.target.as_ref().and_then(|t| v.row(t.as_str()));
    let correct = account.is_some_and(|a| a.manage && a.on_drift == OnDrift::Correct);
    let mut found = std::mem::take(&mut next.drift);
    for d in &mut found {
        let old = row.found.iter().find(|x| x.path == d.path);
        d.since = old.map_or(now, |x| x.since);
    }
    let fight = found.iter().find(|d| row.fights(&d.path)).map(|d| d.path.clone());
    if correct
        && fight.is_none()
        && found.iter().any(|d| d.correctable)
        && !matches!(next.step, Step::Call(_))
    {
        let mut s = s.clone();
        if let Some(c) = &mut s.cloud {
            c.correct = true;
        }
        let again = b.next(s).await?;
        // Whatever the engine thinks: a correction changes something and loses nothing.
        match &again.step {
            Step::Call(c) if c.effect == Effect::Change && !c.loss.is_loss() => {
                row.corrects = found.iter().filter(|d| d.correctable).map(|d| d.path.clone()).collect();
                next = again;
            }
            Step::Wait { .. } => next = again,
            _ => {}
        }
        next.drift.clear();
    }
    let was = o.condition("Drift").is_some_and(|c| c.answer == Answer::Yes);
    if !found.is_empty() || was {
        let text = match &found[..] {
            [] => "as described again".into(),
            all => {
                let mut t: Vec<String> = all
                    .iter()
                    .take(3)
                    .map(|d| format!("{} is {} instead of {}", d.path, short(&d.found), short(&d.wanted)))
                    .collect();
                if all.len() > 3 {
                    t.push(format!("and {} more", all.len() - 3));
                }
                t.join(", ")
            }
        };
        let share = super::lacks_share(v, o);
        let (reason, fix) = match (&fight, share) {
            _ if found.is_empty() => ("Same", String::new()),
            // It may be the files that have changed, and nothing may follow them.
            (_, Some(f)) => ("Changed", f.fix),
            (Some(p), _) => ("Fighting", format!("something else writes {p} again and again. It was put right {FIGHT} times today and is now left alone")),
            _ if correct => ("Changed", "what can be put right without losing anything is put right. The rest waits for a change of the files".into()),
            _ => ("Changed", "take it over into the files, or undo it in the account".into()),
        };
        o.set_condition(Condition {
            name: "Drift".into(),
            answer: if found.is_empty() { Answer::No } else { Answer::Yes },
            reason: reason.into(),
            text,
            fix,
            since: now,
        });
    }
    row.found = found;
    Ok(next)
}
fn short(v: &Value) -> String {
    if *v == Value::Null {
        return "nothing".into();
    }
    let t = v.to_json().map_or_else(|_| format!("{v:?}"), |j| j.to_string());
    if t.chars().count() <= 60 { t } else { format!("{}…", t.chars().take(60).collect::<String>()) }
}
