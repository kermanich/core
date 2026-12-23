//! `Bucket` with the class `aws`: a bucket on S3 that is never public and keeps old versions, and a policy
//! that refuses requests without TLS. AWS deletes only an empty bucket, and nothing here ever empties one: a
//! person starts `empty` on the part and signs it.
use super::{child, have, link, not_ready, part, retire};
use crate::builtin::{Context, Controller, next, one_role, refused, retiring, set};
use kermanich_model::{Action, Loss, Object, PlanLine, Value, units};
use kermanich_proto::{
    BoxFuture,
    engine::{Child, Next, Outcome, Perform, Reading, Step, Subject},
};
use std::collections::BTreeMap;

pub const BUCKET: &str = "AWS::S3::Bucket";
pub const POLICY: &str = "AWS::S3::BucketPolicy";
const DAY: u64 = 86_400_000;
pub(crate) const KEYS: [&str; 3] = ["bucket", "endpoint", "region"];

/// A length of time in whole days. `None`: it is not written. `Err`: it is not one of whole days.
fn days(o: &Object, field: &str) -> Option<Result<i64, ()>> {
    let ms = o.spec.get(field).and_then(Value::as_text).map(|t| units::duration(t).unwrap_or(1))?;
    Some(if ms >= DAY && ms % DAY == 0 { Ok((ms / DAY) as i64) } else { Err(()) })
}
pub fn check(o: &Object) -> Vec<(String, String)> {
    ["versions.keep", "abortUploadsAfter"]
        .into_iter()
        .filter(|f| days(o, f) == Some(Err(())))
        .map(|f| (format!("spec.{f}"), "has to be whole days, at least one, such as 30d".into()))
        .collect()
}
/// A first limit for old versions deletes some. The definition sees only a limit that gets shorter.
pub fn loss(old: &Object, new: &Object) -> Option<PlanLine> {
    (days(old, "versions.keep").is_none() && days(new, "versions.keep").is_some()).then(|| {
        let mut l = PlanLine::new(format!("{BUCKET}/{}", new.name), Action::Change);
        l.path = "spec.LifecycleConfiguration".into();
        l.why = format!("part of {}", new.label());
        l.loss = Loss::Named("old versions of objects".into());
        l
    })
}
pub fn parts(o: &Object) -> Vec<Child> {
    let name = o.name.as_str();
    let on = |keys: &[&'static str]| Value::map(keys.iter().map(|k| (*k, Value::Bool(true))));
    let days = |f: &str| days(o, f).and_then(Result::ok);
    let abort = Value::map([("DaysAfterInitiation", days("abortUploadsAfter").unwrap_or(7).into())]);
    let mut rules = vec![Value::map([
        ("Id", "unfinished-uploads".into()),
        ("Status", "Enabled".into()),
        ("AbortIncompleteMultipartUpload", abort),
    ])];
    if let Some(n) = days("versions.keep") {
        rules.push(Value::map([
            ("Id", "old-versions".into()),
            ("Status", "Enabled".into()),
            ("NoncurrentVersionExpiration", Value::map([("NoncurrentDays", n.into())])),
        ]));
    }
    let owner = Value::map([("ObjectOwnership", "BucketOwnerEnforced".into())]);
    let bucket = Value::map([
        ("VersioningConfiguration", Value::map([("Status", "Enabled".into())])),
        (
            "PublicAccessBlockConfiguration",
            on(&["BlockPublicAcls", "BlockPublicPolicy", "IgnorePublicAcls", "RestrictPublicBuckets"]),
        ),
        // Lists of rights on single objects are switched off. Only policies count.
        ("OwnershipControls", Value::map([("Rules", Value::List(vec![owner]))])),
        ("LifecycleConfiguration", Value::map([("Rules", Value::List(rules))])),
    ]);
    let arn = link(BUCKET, name, "Arn");
    let mut inside = arn.clone();
    set(&mut inside, "suffix", "/*".into());
    let refuse = Value::map([
        ("Sid", "OnlyWithTls".into()),
        ("Effect", "Deny".into()),
        ("Principal", "*".into()),
        ("Action", "s3:*".into()),
        ("Resource", Value::List(vec![arn, inside])),
        ("Condition", Value::map([("Bool", Value::map([("aws:SecureTransport", Value::text("false"))]))])),
    ]);
    let policy = Value::map([
        ("Bucket", link(BUCKET, name, "")),
        (
            "PolicyDocument",
            Value::map([("Version", "2012-10-17".into()), ("Statement", Value::List(vec![refuse]))]),
        ),
    ]);
    vec![part(BUCKET, name, bucket), part(POLICY, name, policy)]
}

pub struct Buckets;
impl Controller for Buckets {
    const KIND: &'static str = "Bucket";
    const CHILDREN: &'static [&'static str] = &[BUCKET, POLICY];
    type Seen = ();
    fn look<'a>(&'a self, _: &'a Context, _: &'a Subject) -> BoxFuture<'a, Result<(), Reading>> {
        Box::pin(async { Ok(()) })
    }
    fn next(&self, s: &Subject, (): ()) -> Next {
        if retiring(s) {
            return next(s, retire(s));
        }
        let want = parts(&s.object);
        let step = if have(s, &want) {
            not_ready(s).unwrap_or(Step::Settled { recheck_seconds: 300 })
        } else {
            Step::Children(want)
        };
        let mut n = next(s, step);
        let real = child(s, BUCKET, &s.object.name).map(|c| &c.status);
        let text = |k: &str| real?.get(k)?.as_text().map(str::to_owned);
        // `media-x1.s3.eu-central-1.amazonaws.com` without the name: clients put it in front again.
        let at = text("identifier").zip(text("RegionalDomainName"));
        if let Some((name, endpoint)) = at.and_then(|(n, d)| {
            let e = format!("https://{}", d.strip_prefix(&format!("{n}."))?);
            Some((n, e))
        }) {
            let region = endpoint.split('.').nth(1).unwrap_or_default().to_owned();
            // The definition names the same ones under `gives`.
            let keys = KEYS.into_iter().zip([name, endpoint, region]);
            let keys: BTreeMap<String, Value> = keys.map(|(k, v)| (k.to_owned(), Value::text(v))).collect();
            keys.iter().for_each(|(k, v)| set(&mut n.status, k, v.clone()));
            n.connection = Some(one_role(keys));
        }
        n
    }
    fn act<'a>(&'a self, _: &'a Context, _: &'a Perform) -> BoxFuture<'a, Outcome> {
        Box::pin(async { refused("Bug", "a Bucket has no steps") })
    }
}
