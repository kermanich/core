//! `Identity`: nothing but an ID that several workloads share. Its name in certificates is
//! `spiffe://<installation>.internal/w/<id>`, as for a workload of its own.
use super::*;

pub struct Identities;
impl Controller for Identities {
    const KIND: &'static str = "Identity";
    type Seen = ();
    fn look<'a>(&'a self, _: &'a Context, _: &'a Subject) -> BoxFuture<'a, Result<(), Reading>> {
        Box::pin(async { Ok(()) })
    }
    fn next(&self, s: &Subject, (): ()) -> Next {
        if retiring(s) {
            return next(s, Step::Gone);
        }
        let mut n = next(s, Step::Settled { recheck_seconds: 3600 });
        set(&mut n.status, "id", s.object.id.to_string().into());
        n
    }
    fn act<'a>(&'a self, _: &'a Context, _: &'a Perform) -> BoxFuture<'a, Outcome> {
        let fault = Fault::new("Bug", "an Identity has no steps");
        Box::pin(async { Outcome::Refused { fault, permanent: true } })
    }
}
