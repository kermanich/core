//! `kermanich status aws` and `kermanich doctor aws`.
use super::{
    AccountRow,
    drift::DriftRow,
    in_cloud,
    sweep::{OutsideRow, SweptRow},
};
use crate::{api::Api, db::SourceRow};
use kermanich_proto::client::Reply;
use kermanich_proto::{
    Fault,
    cloud::{
        AccountUse, CloudReply, CloudRequest, CloudStatus, InCloud, Left, Look, Place, Role, RoleCheck,
        Urgency,
    },
};
use std::collections::{BTreeMap, BTreeSet};
use tokio::sync::mpsc;

impl Api {
    /// `early` takes the parts of an answer that does not fit into one message.
    pub async fn cloud(
        &self,
        who: &str,
        r: CloudRequest,
        early: &mpsc::Sender<Reply>,
    ) -> Result<CloudReply, Fault> {
        match r {
            CloudRequest::Import { place, folder, kinds, only } => {
                let mut all = self.import(place, &folder, kinds, only).await?.pieces(16 << 20);
                let last = all.pop().unwrap_or_default();
                for p in all {
                    let p = Reply::Cloud(CloudReply::Import(Box::new(p)));
                    early.send(p).await.map_err(|_| Fault::new("Interrupted", "the caller has left"))?;
                }
                Ok(CloudReply::Import(Box::new(last)))
            }
            CloudRequest::Status => Ok(CloudReply::Status(self.cloud_status())),
            CloudRequest::Doctor { place } => Ok(CloudReply::Doctor(self.cloud_doctor(place).await?)),
            CloudRequest::Price { files, target } => {
                let (l, _) = self.load(files, &target, who, crate::people::Rights::need_plan)?;
                Ok(CloudReply::Price(Box::new(self.planner.price(&l).await?)))
            }
            CloudRequest::Left { place } => {
                let i = &self.c.installation;
                let all = super::sweep::left(&self.c.db.view(), &self.planner.engines, i, place).await?;
                Ok(CloudReply::Left(Left { installation: i.clone(), all }))
            }
            CloudRequest::Costs { days } => Ok(CloudReply::Costs(self.cloud_costs(days).await?)),
        }
    }
    fn cloud_status(&self) -> CloudStatus {
        let v = self.c.db.view();
        let engines = &self.planner.engines;
        let shares = crate::outside::Shares::of(&v);
        let accounts = v.rows::<AccountRow>("").into_iter().map(|a| {
            let mine: Vec<_> = v.of_target(&a.target).into_iter().filter(|o| in_cloud(&o.kind)).collect();
            let paths: BTreeSet<String> = mine.iter().map(|o| v.path(&o.namespace)).collect();
            let missing = paths.iter().filter_map(|p| super::lacking(&shares, &a, p)).collect();
            let looks = engines.looks.lock().unwrap();
            AccountUse {
                missing,
                place: a.place,
                folder: v.row::<SourceRow>(a.target.as_str()).map(|s| s.folder).unwrap_or_default(),
                manage: a.manage,
                correct: a.on_drift == kermanich_proto::cloud::OnDrift::Correct,
                objects: mine.len() as u32,
                oldest_look: mine.iter().map(|o| looks.get(&o.id).copied().unwrap_or(0)).min().unwrap_or(0),
                kinds: mine.iter().map(|o| o.kind.clone()).collect(),
            }
        });
        CloudStatus {
            accounts: accounts.collect(),
            budgets: engines.budgets().map(|b| b.uses()).unwrap_or_default(),
            drift: v
                .rows::<DriftRow>("")
                .into_iter()
                .filter(|r| !r.is_empty())
                .filter_map(|r| Some((v.object(&r.object)?.label(), r.found, r.corrected.len() as u32)))
                .collect(),
            strays: v.rows::<OutsideRow>("").into_iter().map(|r| r.stray).collect(),
            swept: v.rows::<SweptRow>("").into_iter().map(|r| r.swept).collect(),
        }
    }
    async fn cloud_doctor(&self, only: Option<Place>) -> Result<Vec<RoleCheck>, Fault> {
        let v = self.c.db.view();
        let mut places: BTreeMap<Place, BTreeSet<String>> = BTreeMap::new();
        for a in v.rows::<AccountRow>("") {
            let kinds = v.of_target(&a.target).into_iter().map(|o| o.kind).filter(|k| in_cloud(k));
            places.entry(a.place).or_default().extend(kinds);
        }
        if let Some(p) = only {
            let kinds = places.remove(&p).unwrap_or_default();
            places = BTreeMap::from([(p, kinds)]);
        }
        if places.is_empty() {
            return Err(Fault::new("NoAccount", "no target names an account")
                .fix("name one: `kermanich doctor aws --account … --region …`"));
        }
        let mut out = Vec::new();
        for (place, kinds) in places {
            for role in [Role::Reader, Role::Writer] {
                let mut c = InCloud {
                    place: place.clone(),
                    target: String::new(),
                    manage: role == Role::Writer,
                    correct: false,
                    credential: None,
                    urgency: Urgency::PersonWaits,
                };
                let engines = &self.planner.engines;
                let b = engines.of_cloud(&place.cloud).ok_or_else(|| {
                    Fault::new("NoEngine", format!("no engine for {} is installed", place.cloud))
                })?;
                engines.lend.forget(&place);
                let missing = async {
                    engines.lend.fill(&mut c, role, "doctor").await?;
                    b.engine
                        .rights(&Look {
                            installation: self.c.installation.clone(),
                            cloud: c.clone(),
                            kinds: kinds.iter().cloned().collect(),
                        })
                        .await
                };
                let (problem, missing) = match missing.await {
                    Ok(m) => (None, m.into_iter().map(|m| m.action).collect()),
                    Err(f) => (Some(f), vec![]),
                };
                out.push(RoleCheck { place: place.clone(), role, problem, missing });
            }
        }
        Ok(out)
    }
}
