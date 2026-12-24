//! A database that begins with the data of another one: `from: Postgres/orders@2026-12-22T14:20:00Z` with a
//! backup, `from: Postgres/orders` with the living one, which then says `movedTo`.
//! It is no dependency, because the other one may go once the new one is made.
use crate::db::View;
use kermanich_model::{Object, State, Value};

const KIND: &str = "Postgres/";
#[derive(Clone, Copy, Debug, PartialEq)]
enum What {
    Living,
    Newest,
    /// Seconds of 1970.
    At(u64),
}
fn read(o: &Object) -> Option<Result<(&str, What), String>> {
    let t = o.spec.get("from").filter(|_| o.kind == "Postgres").and_then(Value::as_text)?;
    let read = || {
        let (label, at) = t.split_once('@').map_or((t, None), |(l, at)| (l, Some(at)));
        let label = Some(label).filter(|l| l.len() > KIND.len() && l.starts_with(KIND))?;
        let what = match at {
            None => What::Living,
            Some("newest") => What::Newest,
            Some(at) => {
                let at = at.parse::<jiff::Timestamp>().ok().filter(|_| at.ends_with('Z'))?;
                What::At(u64::try_from(at.as_second()).ok()?)
            }
        };
        Some((label, what))
    };
    Some(read().ok_or_else(|| "is not like Postgres/orders@2026-12-22T14:20:00Z or Postgres/orders".into()))
}
/// The one whose backups or data this begins with.
pub fn source(o: &Object) -> Option<&str> {
    read(o)?.ok().map(|r| r.0)
}
/// The other one says who may have its data.
fn agrees(other: &Object, o: &Object) -> bool {
    crate::compile::may(other, &o.label(), "restore")
}
fn moved(o: &Object) -> Option<&str> {
    o.spec.get("movedTo").filter(|_| o.kind == "Postgres").and_then(Value::as_text)
}
/// What the engine gets to see of others: the one that this begins with, if that one agrees, and the one that
/// this has moved to, if that one copies it.
pub fn given(v: &View, o: &Object) -> Vec<(String, Object)> {
    let see = |label: &str| Some((label.to_owned(), v.named(&o.namespace, label)?));
    // One that was deleted agrees to nothing. Somebody has signed for it.
    let past = |label: &str| {
        let r = crate::past::find(v, &o.namespace, label).filter(|r| r.open.contains(&o.id))?;
        Some((label.to_owned(), crate::past::object(&r, o)))
    };
    let from = read(o).and_then(Result::ok).map(|r| r.0);
    let from = from.and_then(|l| see(l).or_else(|| past(l))).filter(|x| agrees(&x.1, o));
    let me = o.label();
    let copies = |x: &Object| matches!(read(x), Some(Ok((l, What::Living))) if l == me);
    let to = moved(o).and_then(see).filter(|x| copies(&x.1));
    from.into_iter().chain(to).collect()
}
/// What is wrong with `movedTo` in a plan.
pub fn check_moved(v: &View, o: &Object) -> Option<String> {
    let to = moved(o)?;
    let old = v.named(&o.namespace, &o.label());
    if old.is_some_and(|x| moved(&x) == Some(to)) {
        return None;
    }
    if o.spec.get("class").and_then(Value::as_text).is_some_and(|c| c != "dev") {
        return Some("is only for `class: dev`".into());
    }
    let there = given(v, o).into_iter().find(|x| x.0 == to);
    let Some((_, new)) = there else {
        return Some(format!("needs {to} to be there first, with `from: {}`", o.label()));
    };
    // The rehearsal tells how long writes stop, and that the copy works at all.
    match new.status.get("copy.word").and_then(Value::as_text) {
        Some("rehearsed" | "good" | "done") => None,
        w => Some(format!(
            "comes too early: the rehearsal of {to} is {}. See `status.copy` there",
            w.unwrap_or("not done")
        )),
    }
}
/// What is wrong with it in a plan. `find` knows the files, `v` what is there already.
pub fn check(v: &View, o: &Object, find: &dyn Fn(&str) -> Option<Object>) -> Option<String> {
    let old = v.named(&o.namespace, &o.label());
    let made = old.as_ref().is_some_and(|x| x.engine_state.get("system").is_some());
    let (label, what) = match read(o)? {
        // It has done its work, and may stay in the file.
        _ if made && old.is_some_and(|x| x.spec.get("from") == o.spec.get("from")) => return None,
        Ok(r) => r,
        Err(why) => return Some(why),
    };
    if label == o.label() {
        let why = "names the database itself. Nothing is written over a database: make a new one with this \
                   `from`, and let the programs use that";
        return Some(why.into());
    }
    if made {
        let why = "comes too late: this database has its content already. Make a new one with this `from`";
        return Some(why.into());
    }
    let there = v.named(&o.namespace, label).filter(|x| x.state != State::Retiring);
    let past = there.is_none().then(|| crate::past::find(v, &o.namespace, label)).flatten();
    let there = there.or_else(|| past.as_ref().map(|r| crate::past::object(r, o)));
    let Some(there) = there else {
        let mut why = format!("names {label}, and there is no such database here with a backup");
        for r in crate::past::named(v, &o.namespace, label).iter().take(3) {
            why += &format!(
                ". One of this name was deleted, and its backups reach {}: `from: Postgres/{}@newest`",
                r.reach(),
                r.id
            );
        }
        return Some(why);
    };
    if past.is_some() && what == What::Living {
        return Some(format!("names a deleted database. Take its backup: `{label}@newest`"));
    }
    let wanted = find(label).unwrap_or_else(|| there.clone());
    if !agrees(&wanted, o) {
        let line = format!("{{to: {}, role: restore}}", o.label());
        return Some(format!("needs the consent of {label}. Add this to its `access`: {line}"));
    }
    if what == What::Living {
        let dev = there.spec.get("class").and_then(Value::as_text).is_none_or(|c| c == "dev");
        return (!dev).then(|| {
            format!("copies only a database of `class: dev`. Take a backup of {label}: `{label}@newest`")
        });
    }
    // The new server reads the backups of the old one with this login.
    let reader = wanted.spec.get("backup.to.reader").and_then(Value::as_text);
    if let Some(l) = reader.filter(|l| past.is_some() && find(l).is_none()) {
        return Some(format!(
            "needs {l}, the login that only reads the backups of {}, and it is not in the files any more",
            there.label()
        ));
    }
    let reader = reader.and_then(|l| Some((l, find(l)?)));
    if let Some((l, secret)) = reader
        && let Some(line) = lacks(&secret, o, "StatefulService", "-pg")
    {
        return Some(format!(
            "reads the backups of {label} with {l}. Add this to the `access` of {l}: {line}"
        ));
    }
    held(&there.status, label, what)
}
/// The entry that a secret lacks for a program that the engine makes for this database. A long name gets a part
/// that only the engine knows, so nothing is said about it here.
fn lacks(secret: &Object, o: &Object, kind: &str, end: &str) -> Option<String> {
    let who = format!("{kind}/{}{end}", o.name);
    let known = secret.kind == "Secret" && o.name.len() <= 32;
    (known && !crate::compile::may(secret, &who, "read")).then(|| format!("{{to: {who}}}"))
}
/// What the logins of `backup.to` lack: field and words. A backup would fail long after the plan was accepted.
pub fn check_logins(o: &Object, find: &dyn Fn(&str) -> Option<Object>) -> Vec<(&'static str, String)> {
    let one = |(path, kind, end): (&'static str, &str, &str)| {
        let label = o.spec.get(path.strip_prefix("spec.")?)?.as_text()?;
        // One that is not there is told as for every link.
        let secret = find(label)?;
        if let Some(line) = lacks(&secret, o, kind, end) {
            return Some((path, format!("needs this in the `access` of {label}: {line}")));
        }
        let has = crate::compile::secret_keys(&secret);
        // `ca` may be missing: then the public authorities in our image count.
        let k = ["key", "secret"].into_iter().find(|k| !has.contains_key(*k))?;
        Some((path, format!("needs the key `{k}` in {label}")))
    };
    let both =
        [("spec.backup.to.login", "StatefulService", "-pg"), ("spec.backup.to.reader", "Job", "-pg-test")];
    both.into_iter().filter_map(one).collect()
}
/// Whether the backups hold that state, from what their engine wrote into `status`.
fn held(status: &Value, label: &str, what: What) -> Option<String> {
    let first = status.get("backup.from").and_then(Value::as_int).and_then(|t| u64::try_from(t).ok());
    let time = |t: u64| crate::builtin::cron::rfc3339(t * 1000);
    let Some(first) = first else {
        return Some(format!(
            "needs a backup of {label}, and nobody knows of one. See `status.backup` there"
        ));
    };
    // After a change of the key nothing can be restored until the first whole backup with the new one.
    let int = |g: &Value, k: &str| g.get(k).and_then(Value::as_int).and_then(|t| u64::try_from(t).ok());
    let gaps = status.get("backup.gaps").and_then(Value::as_list).unwrap_or_default().iter();
    let mut gaps = gaps.filter_map(|g| Some((int(g, "from")?, int(g, "to").unwrap_or(u64::MAX))));
    let gap = gaps.find(|(from, to)| matches!(what, What::At(at) if (*from..*to).contains(&at)));
    if let Some((from, _)) = gap {
        return Some(format!(
            "is a moment for which there is no backup: {label} got a new key at {}, and its first whole backup \
             after that came later. See `status.backup.gaps` there",
            time(from)
        ));
    }
    match what {
        What::At(at) if at < first => {
            Some(format!("is before the oldest backup of {label}, {}", time(first)))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kermanich_model::{Id, Origin};
    fn object(spec: Value) -> Object {
        Object {
            id: Id::fresh(),
            kind: "Postgres".into(),
            definition: String::new(),
            namespace: Id::from_parts(1, 1),
            name: "again".into(),
            owner: None,
            origin: Origin::default(),
            spec,
            spec_version: 1,
            status: Value::Null,
            engine_state: Value::Null,
            state: State::Wanted,
            conditions: vec![],
            revision: 1,
            created: 0,
        }
    }
    #[test]
    fn the_word_after_from() {
        let of = |t: &str| {
            let o = object(Value::map([("from", Value::text(t))]));
            read(&o).unwrap().map(|(l, at)| (l.to_owned(), at)).ok()
        };
        let label = "Postgres/orders".to_owned();
        assert_eq!(of("Postgres/orders@1970-01-02T00:00:00Z"), Some((label.clone(), What::At(86_400))));
        assert_eq!(of("Postgres/orders@newest"), Some((label.clone(), What::Newest)));
        assert_eq!(of("Postgres/orders"), Some((label, What::Living)));
        for bad in
            ["Postgres/", "Postgres/@newest", "Volume/x@newest", "Postgres/o@1970-01-02T00:00:00+01:00"]
        {
            assert_eq!(of(bad), None, "{bad}");
        }
    }
    #[test]
    fn a_moment_that_no_backup_holds() {
        let gap = |from: i64, to: Option<i64>| {
            Value::map([("from", Value::Int(from)), ("to", to.map_or(Value::Null, Value::Int))])
        };
        let status = |gaps: Vec<Value>| {
            let b = Value::map([("from", Value::Int(100)), ("gaps", Value::List(gaps))]);
            Value::map([("backup", b)])
        };
        let ask = |s: &Value, what: What| held(s, "Postgres/orders", what);
        assert!(ask(&Value::Null, What::Newest).unwrap().contains("nobody knows of one"));
        let s = status(vec![gap(200, Some(300)), gap(400, None)]);
        assert!(ask(&s, What::At(99)).unwrap().contains("before the oldest"));
        for (at, good) in [(100, true), (199, true), (200, false), (299, false), (300, true), (400, false)] {
            assert_eq!(ask(&s, What::At(at)).is_none(), good, "{at}");
        }
        // The first backup with the new key is not there yet, so the newest state is still the old one's.
        assert!(ask(&s, What::Newest).is_none());
    }
    #[test]
    fn the_plan_names_what_a_login_lacks() {
        let to = Value::map([("login", Value::text("Secret/a")), ("reader", Value::text("Secret/b"))]);
        let o = object(Value::map([("backup", Value::map([("to", to)]))]));
        let all = |keys: &'static [&'static str], with: bool| {
            let find = move |label: &str| {
                let keys = Value::List(keys.iter().map(|k| Value::text(*k)).collect());
                let source = Value::map([("import", Value::map([("keys", keys)]))]);
                let to = Value::map([("to", Value::text("StatefulService/again-pg"))]);
                let access = Value::List(if with { vec![to] } else { vec![] });
                let mut secret = object(Value::map([("source", source), ("access", access)]));
                secret.kind = "Secret".into();
                (label != "Secret/b").then_some(secret)
            };
            check_logins(&o, &find)
        };
        let ask = |keys| all(keys, true);
        let closed = all(&["key", "secret", "ca"], false);
        assert!(closed.len() == 1 && closed[0].1.contains("{to: StatefulService/again-pg}"), "{closed:?}");
        assert!(ask(&["key", "secret", "ca"]).is_empty(), "and one that is missing is told by others");
        assert!(ask(&["key", "secret"]).is_empty(), "without `ca` the public authorities count");
        let all = ask(&["key", "ca"]);
        assert!(
            all.len() == 1 && all[0].0 == "spec.backup.to.login" && all[0].1.contains("`secret` in Secret/a")
        );
    }
    #[test]
    fn only_with_the_word_restore() {
        let with = |role: &str| {
            let entry = Value::map([("to", Value::text("Postgres/again")), ("role", role.into())]);
            object(Value::map([("access", Value::List(vec![entry]))]))
        };
        let me = object(Value::Null);
        assert!(agrees(&with("restore"), &me));
        assert!(!agrees(&with("owner"), &me) && !agrees(&object(Value::Null), &me));
    }
}
