//! Credentials for one call. They come from the broker, stay in memory, and go no further than the
//! engine that makes the call.
use kermanich_proto::{
    BoxFuture, Fault,
    cloud::{BrokerReply, BrokerRequest, Credential, InCloud, Place, Role},
    wire,
};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, Mutex},
};

pub trait Lender: Send + Sync {
    fn ask(&self, r: BrokerRequest) -> BoxFuture<'_, Result<BrokerReply, Fault>>;
}
/// The broker in its own process.
pub struct Socket(pub PathBuf);
impl Lender for Socket {
    fn ask(&self, r: BrokerRequest) -> BoxFuture<'_, Result<BrokerReply, Fault>> {
        Box::pin(async move {
            let limit = std::time::Duration::from_secs(30);
            let late = || Err(Fault::new("Timeout", "the credential broker did not answer within 30 s"));
            tokio::time::timeout(limit, wire::call(&self.0, &r)).await.unwrap_or_else(|_| late())
        })
    }
}

/// A credential is used until this long before its end.
const SPARE_MS: u64 = 300_000;
type Key = (Place, Role, String);

#[derive(Clone, Default)]
pub struct Lend(Arc<Inner>);
#[derive(Default)]
struct Inner {
    lender: Mutex<Option<(Arc<dyn Lender>, crate::world::World)>>,
    known: Mutex<HashMap<Key, Credential>>,
}
impl Lend {
    pub fn from(&self, l: Arc<dyn Lender>, world: crate::world::World) {
        *self.0.lender.lock().unwrap() = Some((l, world));
    }
    /// `reason` ends up in the log of the account, so that each change there has a name here.
    pub async fn get(&self, place: &Place, role: Role, reason: &str) -> Result<Credential, Fault> {
        let Some((lender, world)) = self.0.lender.lock().unwrap().clone() else {
            return Err(Fault::new("NoBroker", "no credential broker is running")
                .fix("install the broker for this cloud"));
        };
        // Readings share one credential. Each change has its own.
        let reason = if role == Role::Reader { "read" } else { reason };
        let key = (place.clone(), role, reason.to_owned());
        let good = |c: &Credential| world.now() + SPARE_MS < c.expires;
        if let Some(c) = self.0.known.lock().unwrap().get(&key).filter(|c| good(c)) {
            return Ok(c.clone());
        }
        match lender.ask(BrokerRequest::Lend { place: place.clone(), role, reason: reason.into() }).await? {
            BrokerReply::Credential(c) => {
                let mut k = self.0.known.lock().unwrap();
                k.retain(|_, c| good(c));
                k.insert(key, c.clone());
                Ok(c)
            }
            BrokerReply::Health(_) => {
                Err(Fault::new("BadAnswer", "the broker gave an answer that does not fit the question"))
            }
        }
    }
    pub async fn fill(&self, c: &mut InCloud, role: Role, reason: &str) -> Result<(), Fault> {
        c.credential = Some(self.get(&c.place, role, reason).await?);
        Ok(())
    }
    /// For a person who asks whether it works now. After the stack of an account was made anew, a credential of the old
    /// role is refused until it ends, which can take an hour.
    pub fn forget(&self, place: &Place) {
        self.0.known.lock().unwrap().retain(|k, _| k.0 != *place);
    }
}
