//! `kermanich cloud price` and `kermanich cloud costs`: what the files of a target would cost a month, against what is
//! there now, and what accounts have cost. Reads only.
//!
//! The engine asks AWS itself, with the role that reads. No service of somebody else hears of it.
use super::{AccountRow, in_cloud};
use crate::{api::Api, builtin, plan::Planner};
use kermanich_file::Loaded;
use kermanich_model::{Object, State};
use kermanich_proto::{
    Fault,
    cloud::{AccountBill, Bill, InCloud, Look, Place, PriceList, Quote, Role, ToPrice, Urgency},
};
use std::collections::BTreeMap;

fn to_price(o: &Object) -> Vec<ToPrice> {
    if in_cloud(&o.kind) {
        return vec![ToPrice { kind: o.kind.clone(), name: o.name.clone(), spec: o.spec.clone() }];
    }
    let parts = builtin::aws::parts(o).into_iter();
    parts.map(|c| ToPrice { kind: c.kind, name: c.name, spec: c.spec }).collect()
}
fn reader(place: Place) -> InCloud {
    InCloud {
        place,
        target: String::new(),
        manage: false,
        correct: false,
        credential: None,
        urgency: Urgency::PersonWaits,
    }
}
impl Planner {
    /// With the right to read, for one account.
    async fn may_read(
        &self,
        place: Place,
    ) -> Result<(InCloud, std::sync::Arc<crate::engines::Backend>), Fault> {
        let b = self
            .engines
            .of_cloud(&place.cloud)
            .ok_or_else(|| Fault::new("NoEngine", format!("no engine for {} is installed", place.cloud)))?;
        let mut c = reader(place);
        self.engines.lend.fill(&mut c, Role::Reader, "prices").await?;
        Ok((c, b.clone()))
    }
    pub async fn price(&self, l: &Loaded) -> Result<PriceList, Fault> {
        let v = self.db.view();
        let a = super::row(&v, &l.target).ok_or_else(|| {
            Fault::new("NoAccount", "target.yaml names no account, so nothing here costs money in a cloud")
        })?;
        let wanted = self.wanted(l)?;
        let there = v.of_target(&l.target.id);
        let there: Vec<&Object> =
            there.iter().filter(|o| in_cloud(&o.kind) && o.state == State::Wanted).collect();
        let (cloud, b) = self.may_read(a.place.clone()).await?;
        let quote = |objects: Vec<ToPrice>| Quote {
            installation: self.installation.clone(),
            cloud: cloud.clone(),
            objects,
        };
        let now = b.engine.prices(&quote(there.into_iter().flat_map(to_price).collect())).await?;
        let after = b.engine.prices(&quote(wanted.iter().flat_map(to_price).collect())).await?;
        Ok(PriceList { place: a.place, now, after })
    }
}
impl Api {
    pub(super) async fn cloud_costs(&self, days: u32) -> Result<Vec<AccountBill>, Fault> {
        // One bill for each account, whatever the regions.
        let v = self.c.db.view();
        let places: BTreeMap<(String, String), Place> = v
            .rows::<AccountRow>("")
            .into_iter()
            .map(|a| ((a.place.cloud.clone(), a.place.account.clone()), a.place))
            .collect();
        if places.is_empty() {
            return Err(Fault::new("NoAccount", "no target names an account"));
        }
        let mut out = Vec::new();
        for place in places.into_values() {
            let bill = async {
                let (cloud, b) = self.planner.may_read(place.clone()).await?;
                let look = Look { installation: self.c.installation.clone(), cloud, kinds: vec![] };
                b.engine.bill(&look, days).await
            };
            let (bill, problem) = match bill.await {
                Ok(b) => (b, None),
                Err(f) => (Bill::default(), Some(f)),
            };
            out.push(AccountBill { place, bill, problem });
        }
        Ok(out)
    }
}
