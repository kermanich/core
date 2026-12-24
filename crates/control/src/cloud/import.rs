//! An existing account as files. Everything is read, nothing is written anywhere, and the files are
//! only given out together with the proof that a plan of them changes nothing.
use crate::{api::Api, db::new_object, engines::Backend};
use kermanich_model::{Link, Object, Value, cloud::Cloud, value::Map};
use kermanich_proto::{
    Fault,
    cloud::{
        AdoptRequest, AdoptResult, ImportReport, Imported, InCloud, Look, Outside, Place, Role, Urgency,
        same_identifier,
    },
    engine::{Reading, Step, Subject},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{sync::Semaphore, task::JoinSet};

/// Questions at once. The budget decides how fast they really go.
const AT_ONCE: usize = 8;
/// How old a reading may be that an interrupted import has left.
const KEEP: Duration = Duration::from_secs(12 * 3600);
/// Larger files are split. The limit for reading one is 1 MiB.
const PART: usize = 700 << 10;

struct One {
    object: Object,
    what: Outside,
    got: AdoptResult,
}

impl Api {
    pub(super) async fn import(
        &self,
        place: Place,
        folder: &str,
        kinds: Vec<String>,
        only: Vec<(String, String)>,
    ) -> Result<ImportReport, Fault> {
        let engines = self.planner.engines.clone();
        let b = engines.of_cloud(&place.cloud).cloned();
        let b =
            b.ok_or_else(|| Fault::new("NoEngine", format!("no engine for {} is installed", place.cloud)))?;
        let db = &self.c.db;
        let target = db.world.id();
        let name = folder.trim_matches('/').rsplit('/').next().unwrap_or_default().to_owned();
        if !kermanich_file::valid_name(&name) {
            return Err(Fault::new("BadFolder", format!("`{folder}` does not end with a usable name")));
        }
        let mut cloud = InCloud {
            place: place.clone(),
            target: target.to_string(),
            manage: false,
            correct: false,
            credential: None,
            urgency: Urgency::PersonWaits,
        };
        engines.lend.forget(&place);
        engines.lend.fill(&mut cloud, Role::Reader, "import").await?;
        let installation = self.c.installation.clone();
        let mut report = ImportReport::default();

        let all = if !only.is_empty() {
            // Most are read without a list. An identifier with several parts is looked up, because AWS may write it in
            // another way than whoever asks.
            let several = only.iter().filter(|(_, id)| id.contains('|')).map(|(k, _)| k.clone());
            several.collect::<BTreeSet<_>>().into_iter().collect()
        } else if kinds.is_empty() {
            b.manifest().await?.types.iter().map(|t| t.kind.clone()).collect()
        } else {
            kinds
        };
        let mut found = Vec::new();
        for r in at_once(all, {
            let (b, engines, cloud, installation) =
                (b.clone(), engines.clone(), cloud.clone(), installation.clone());
            move |kind: String| {
                let (b, engines, mut cloud, installation) =
                    (b.clone(), engines.clone(), cloud.clone(), installation.clone());
                async move {
                    // A long import outlives a credential.
                    let r = engines.lend.fill(&mut cloud, Role::Reader, "import").await;
                    let look = Look { installation, cloud, kinds: vec![kind.clone()] };
                    match r {
                        Ok(()) => (kind, b.engine.inventory(&look).await),
                        Err(f) => (kind, Err(f)),
                    }
                }
            }
        })
        .await
        {
            match r {
                (_, Ok(i)) => {
                    found.extend(i.found);
                    report.not_listed.extend(i.not_listed.into_iter().map(|(k, f)| (k, f.text)));
                }
                (k, Err(f)) => report.not_listed.push((k, f.text)),
            }
        }
        if !only.is_empty() {
            let is =
                |f: &Outside, (k, id): &(String, String)| f.kind == *k && same_identifier(&f.identifier, id);
            found.retain(|f: &Outside| only.iter().any(|o| is(f, o)));
            let rest: Vec<Outside> = only
                .iter()
                .filter(|o| !found.iter().any(|f| is(f, o)))
                .map(|(k, id)| Outside { kind: k.clone(), handle: place.handle(id), identifier: id.clone() })
                .collect();
            found.extend(rest);
            // Whatever could not be listed is read now, and the answer to that says more.
            report.not_listed.clear();
        }
        // Nothing could be listed: then the account is not empty, we are blind.
        if found.is_empty() && !report.not_listed.is_empty() {
            let (k, why) = &report.not_listed[0];
            return Err(Fault::new("CannotRead", format!("nothing could be listed. {k}: {why}"))
                .fix(format!("kermanich doctor {}", place.cloud)));
        }
        let mut all: Vec<One> = Vec::new();
        let mut names: BTreeSet<(String, String)> = BTreeSet::new();
        let mut read = at_once(found, {
            let (b, engines, cloud, installation) =
                (b.clone(), engines.clone(), cloud.clone(), installation.clone());
            move |what: Outside| {
                let (b, engines, mut cloud, installation) =
                    (b.clone(), engines.clone(), cloud.clone(), installation.clone());
                async move {
                    // An import of a large account takes hours. The one after a lost connection goes on.
                    let key = (cloud.place.clone(), what.kind.clone(), what.handle.clone());
                    if let Some((r, at)) = engines.adopted.lock().unwrap().get(&key)
                        && at.elapsed() < KEEP
                    {
                        return (what, Ok(r.clone()));
                    }
                    let r = engines.lend.fill(&mut cloud, Role::Reader, "import").await;
                    let a = AdoptRequest { installation, cloud, what: what.clone() };
                    let r = match r {
                        Ok(()) => b.engine.adopt(&a).await,
                        Err(f) => Err(f),
                    };
                    if let Ok(r) = &r {
                        engines.adopted.lock().unwrap().insert(key, (r.clone(), Instant::now()));
                    }
                    (what, r)
                }
            }
        })
        .await;
        engines.adopted.lock().unwrap().clear();
        read.sort_by(|a, b| (&a.0.kind, &a.0.identifier).cmp(&(&b.0.kind, &b.0.identifier)));
        for (what, got) in read {
            let id = format!("{} {}", what.kind, what.identifier);
            let got = match got {
                Ok(g) => g,
                Err(f) => {
                    report.unreadable.push((id, f.text));
                    continue;
                }
            };
            if let Some(why) = got.made_by_cloud {
                report.made_by_cloud.push((id, why));
                continue;
            }
            if let Some(owner) = got.owner {
                report.others.push((id, owner));
                continue;
            }
            let seen = secrets(&what.kind, &got.spec);
            if !seen.is_empty() {
                let list: Vec<String> = seen.iter().map(|(p, w)| format!("`{p}` looks like {w}")).collect();
                report.secrets.push((id, list.join(", ")));
                continue;
            }
            let wish = got.name.clone().unwrap_or_else(|| what.identifier.clone());
            let name = unique(&mut names, &what.kind, &wish);
            let mut o = new_object(
                db.world.id(),
                &what.kind,
                target.clone(),
                &name,
                got.spec.clone(),
                db.world.now(),
            );
            o.status = got.status.clone();
            report.cannot_check.extend(got.cannot_check.iter().map(|c| (o.label(), c.clone())));
            all.push(One { object: o, what, got });
        }
        connect(&mut all);

        let known: BTreeMap<String, &Object> = all.iter().map(|o| (o.object.label(), &o.object)).collect();
        for one in &all {
            if let Err(why) = self.proof(&b, one, &known, &cloud, &target).await {
                report.not_empty.push((one.object.label(), why));
            }
        }
        report.imported = all
            .iter()
            .map(|o| Imported {
                kind: o.what.kind.clone(),
                name: o.object.name.clone(),
                identifier: o.what.identifier.clone(),
            })
            .collect();
        report.files = files(&all, folder, &name, &target.to_string(), &installation, &place);
        let loaded: kermanich_file::Files =
            report.files.iter().map(|(f, t)| (f.clone(), t.clone().into_bytes())).collect();
        match kermanich_file::load(folder, &mut |_: Option<&str>| Ok(loaded.clone())) {
            kermanich_file::Read::Complete(l) if l.objects.len() == all.len() => {
                // What is in the files is what was proven.
                let by_name: BTreeMap<_, _> =
                    all.iter().map(|o| ((o.object.kind.as_str(), o.object.name.as_str()), o)).collect();
                for (d, o) in l
                    .objects
                    .iter()
                    .filter_map(|d| Some((d, *by_name.get(&(d.kind.as_str(), d.name.as_str()))?)))
                {
                    if d.spec != o.object.spec || d.adopt.as_deref() != Some(&o.what.identifier) {
                        report
                            .not_empty
                            .push((o.object.label(), "the file says something else than the account".into()));
                    }
                }
            }
            kermanich_file::Read::Complete(l) => report.not_empty.push((
                folder.into(),
                format!("{} of {} objects are in the files", l.objects.len(), all.len()),
            )),
            kermanich_file::Read::Broken(e) => {
                report.not_empty.extend(e.iter().map(|e| (format!("{}:{}", e.file, e.line), e.what.clone())))
            }
            kermanich_file::Read::Unreadable(why) => report.not_empty.push((folder.into(), why)),
        }
        Ok(report)
    }

    /// The controller itself looks at the new object and finds nothing to do.
    async fn proof(
        &self,
        b: &Arc<Backend>,
        one: &One,
        known: &BTreeMap<String, &Object>,
        cloud: &InCloud,
        target: &kermanich_model::Id,
    ) -> Result<(), String> {
        let o = &one.object;
        let d = kermanich_types::get(&o.kind).ok_or("the type is not installed")?;
        // Links stand for text, so the check sees what they mean.
        if let Err(p) = d.check(&o.spec) {
            return Err(p.iter().map(ToString::to_string).collect::<Vec<_>>().join(", "));
        }
        // `adopt` has compared its spec with what AWS said. What is left to prove is that every link
        // means the text it replaced, so that spec is the reading here, and this costs no call.
        let mut real = one.got.spec.as_map().cloned().unwrap_or_default();
        real.extend(one.got.status.as_map().cloned().unwrap_or_default());
        let used = crate::refs::uses(&o.kind, &o.spec)
            .into_iter()
            .filter_map(|(_, l)| Some((l.clone(), (*known.get(&l)?).clone())))
            .collect();
        let s = Subject {
            object: o.clone(),
            installation: self.c.installation.clone(),
            namespace_path: "/".into(),
            handle: Some(one.what.handle.clone()),
            reading: Some(Reading::Found { handle: one.what.handle.clone(), values: Value::Map(real) }),
            children: vec![],
            used,
            done: vec![],
            answers: BTreeMap::new(),
            operation: None,
            now: self.c.db.world.now(),
            cloud: Some(InCloud { credential: None, target: target.to_string(), ..cloud.clone() }),
            machine: None,
            copied_from: None,
        };
        let n = b.next(s).await.map_err(|f| f.text)?;
        match n.step {
            Step::Settled { .. } if n.drift.is_empty() => Ok(()),
            Step::Settled { .. } => {
                Err(n.drift.iter().map(|d| d.path.clone()).collect::<Vec<_>>().join(", "))
            }
            Step::Failed(f) => Err(f.text),
            Step::Wait { why, .. } => Err(why),
            s => Err(format!("{s:?}")),
        }
    }
}

async fn at_once<T: Send + 'static, R: Send + 'static, F: Future<Output = R> + Send + 'static>(
    all: Vec<T>,
    f: impl Fn(T) -> F,
) -> Vec<R> {
    let slots = Arc::new(Semaphore::new(AT_ONCE));
    let mut set = JoinSet::new();
    for x in all {
        let (work, slots) = (f(x), slots.clone());
        set.spawn(async move {
            let _slot = slots.acquire().await;
            work.await
        });
    }
    set.join_all().await
}

/// Fields that look like a secret, with what they look like. Their values are never repeated.
fn secrets(kind: &str, spec: &Value) -> Vec<(String, &'static str)> {
    use kermanich_file::secret::{suspect, suspect_in_script};
    use kermanich_model::{Field, Type};
    fn walk(
        v: &Value,
        f: Option<&Field>,
        at: &str,
        name: Option<&str>,
        out: &mut Vec<(String, &'static str)>,
    ) {
        let join = |k: &str| if at.is_empty() { k.to_owned() } else { format!("{at}.{k}") };
        match v {
            Value::Text(t) => {
                let script = at.ends_with("UserData").then(|| {
                    use base64::{Engine, prelude::BASE64_STANDARD};
                    let b = BASE64_STANDARD.decode(t).ok().and_then(|b| String::from_utf8(b).ok());
                    suspect_in_script(b.as_deref().unwrap_or(t))
                });
                out.extend(script.flatten().or_else(|| suspect(name, t)).map(|w| (at.to_owned(), w)));
            }
            Value::List(l) => {
                let of = f.and_then(|f| match f.shape() {
                    Type::List(of) => Some(&**of),
                    _ => None,
                });
                l.iter().enumerate().for_each(|(i, x)| walk(x, of, &join(&i.to_string()), name, out));
            }
            Value::Map(m) => {
                // `{Name: DB_PASSWORD, Value: …}`: people chose the name that stands beside the value.
                let called = ["Name", "Key", "ParameterKey"].iter().find_map(|k| m.get(*k)?.as_text());
                for (k, x) in m {
                    let beside = called.filter(|_| k.ends_with("Value"));
                    let (of, name) = match f.map(Field::shape) {
                        Some(Type::Object(fields)) => (fields.get(k), beside),
                        Some(Type::Map(of)) => (Some(&**of), Some(k.as_str())),
                        _ => (None, beside.or(Some(k.as_str()))),
                    };
                    walk(x, of, &join(k), name, out);
                }
            }
            _ => {}
        }
    }
    let d = kermanich_types::get(kind);
    let mut out = vec![];
    walk(spec, d.as_ref().map(|d| &d.spec), "", None, &mut out);
    out
}
/// A name that files allow, and that no other object of this kind has.
fn unique(taken: &mut BTreeSet<(String, String)>, kind: &str, wish: &str) -> String {
    let wish = wish.rsplit(['/', ':']).find(|p| !p.is_empty()).unwrap_or(wish);
    let mut name: String =
        wish.to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    while name.contains("--") {
        name = name.replace("--", "-");
    }
    let name: String = name.trim_matches('-').chars().take(58).collect();
    let name = name.trim_matches('-');
    let name = if name.is_empty() { "unnamed" } else { name };
    let mut n = name.to_owned();
    let mut i = 1;
    while !taken.insert((kind.to_owned(), n.clone())) {
        i += 1;
        n = format!("{name}-{i}");
    }
    n
}

/// A value that can belong to only one thing, whatever field it stands in.
fn telling(v: &str) -> bool {
    let id = v.split_once('-').is_some_and(|(a, b)| {
        a.bytes().all(|c| c.is_ascii_lowercase())
            && (8..=17).contains(&b.len())
            && b.bytes().all(|c| c.is_ascii_hexdigit())
    });
    v.starts_with("arn:")
        || v.starts_with("https://")
        || id
        || v.len() == 36 && v.bytes().filter(|b| *b == b'-').count() == 4
}
/// Puts links in place of identifiers of imported objects. Never a circle, because then each would
/// wait for the other.
fn connect(all: &mut [One]) {
    let mut by_text: BTreeMap<String, Vec<(usize, String)>> = BTreeMap::new();
    for (i, o) in all.iter().enumerate() {
        for (k, v) in o.got.status.as_map().into_iter().flatten() {
            if let Some(t) = v.as_text().filter(|t| !t.is_empty()) {
                by_text.entry(t.into()).or_default().push((i, k.clone()));
            }
        }
    }
    // Several things with the same text: then it says nothing.
    by_text.retain(|_, l| l.iter().all(|x| x.0 == l[0].0));
    let kinds: Vec<(String, String)> = all
        .iter()
        .map(|o| (o.object.kind.rsplit("::").next().unwrap_or_default().to_owned(), o.object.label()))
        .collect();
    let mut uses: Vec<BTreeSet<usize>> = vec![BTreeSet::new(); all.len()];
    for i in 0..all.len() {
        let Some(d) = kermanich_types::get(&all[i].object.kind) else { continue };
        let Some(c) = d.cloud.as_deref() else { continue };
        let mut spec = all[i].object.spec.clone();
        let Value::Map(m) = &mut spec else { continue };
        for (k, v) in m.iter_mut().filter(|(k, _)| !own_name(c, k)) {
            if d.spec.at(k).is_none() {
                continue;
            }
            put_links(v, k, &mut |text, field| {
                let (hit, suffix) = match by_text.get(text) {
                    Some(h) => (h, ""),
                    None => {
                        // `arn:…:bucket/*`
                        let cut = text
                            .starts_with("arn:")
                            .then(|| {
                                text.char_indices()
                                    .skip(8)
                                    .filter(|(_, c)| *c == '/' || *c == ':')
                                    .map(|x| x.0)
                            })
                            .into_iter()
                            .flatten();
                        let at = cut.filter(|i| by_text.contains_key(&text[..*i])).last()?;
                        (&by_text[&text[..at]], &text[at..])
                    }
                };
                let (j, name) =
                    hit.iter().min_by_key(|h| (h.1 != "identifier", h.1 != "Arn", h.1.clone()))?;
                let fits = telling(text) || field.contains(kinds[*j].0.as_str());
                if *j == i || !fits || reaches(&uses, *j, i) {
                    return None;
                }
                uses[i].insert(*j);
                let field = if name == "identifier" { String::new() } else { name.clone() };
                Some(Link { from: kinds[*j].1.clone(), field, suffix: suffix.into() }.value())
            });
        }
        // Only where the type allows a link. Otherwise the text stays.
        if d.check(&spec).is_ok() {
            all[i].object.spec = spec;
        }
    }
}
fn own_name(c: &Cloud, k: &str) -> bool {
    c.we_name_it && c.identifier.len() == 1 && c.identifier[0] == k || k == c.tags.property
}
fn reaches(uses: &[BTreeSet<usize>], from: usize, to: usize) -> bool {
    let (mut todo, mut seen) = (vec![from], BTreeSet::new());
    while let Some(x) = todo.pop() {
        if x == to {
            return true;
        }
        if seen.insert(x) {
            todo.extend(&uses[x]);
        }
    }
    false
}
fn put_links(v: &mut Value, field: &str, f: &mut impl FnMut(&str, &str) -> Option<Value>) {
    match v {
        Value::Text(t) => {
            if let Some(l) = f(t, field) {
                *v = l;
            }
        }
        Value::List(l) => l.iter_mut().for_each(|x| put_links(x, field, f)),
        Value::Map(m) => m.iter_mut().for_each(|(k, x)| put_links(x, k, f)),
        _ => {}
    }
}

fn files(
    all: &[One],
    folder: &str,
    name: &str,
    target: &str,
    installation: &str,
    place: &Place,
) -> Vec<(String, String)> {
    let folder = folder.trim_matches('/');
    let account = Value::map([
        ("account", place.account.as_str().into()),
        ("region", place.region.as_str().into()),
        ("manage", Value::Bool(false)),
        ("drift", "report".into()),
    ]);
    let head = Value::map([
        ("target", target.into()),
        ("installation", installation.into()),
        ("namespace", Value::text(format!("/{name}"))),
        (place.cloud.as_str(), account),
    ]);
    let mut out = vec![(
        format!("{folder}/target.yaml"),
        format!(
            "# Only observed: nothing in the account is changed until `manage` is true.\n{}",
            kermanich_file::write(&head, None)
        ),
    )];
    let mut by_file: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut sizes: BTreeMap<String, usize> = BTreeMap::new();
    for o in all {
        let mut m = Map::new();
        m.insert("kind".into(), o.object.kind.as_str().into());
        m.insert("name".into(), o.object.name.as_str().into());
        m.insert("adopt".into(), o.what.identifier.as_str().into());
        m.insert("spec".into(), o.object.spec.clone());
        let text = kermanich_file::write(&Value::Map(m), kermanich_types::get(&o.object.kind));
        let service = o.object.kind.split("::").nth(1).unwrap_or("other").to_lowercase();
        // A service with thousands of objects gets several files.
        let size = sizes.entry(service.clone()).or_default();
        *size += text.len() + 4;
        let file = match *size / PART {
            0 => service,
            n => format!("{service}-{}", n + 1),
        };
        by_file.entry(file).or_default().push(text);
    }
    out.extend(by_file.into_iter().map(|(s, docs)| (format!("{folder}/{s}.yaml"), docs.join("---\n"))));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn names_that_files_allow() {
        let mut t = BTreeSet::new();
        assert_eq!(
            unique(&mut t, "A", "https://sqs.eu-north-1.amazonaws.com/123/My_Queue.fifo"),
            "my-queue-fifo"
        );
        assert_eq!(unique(&mut t, "A", "my queue fifo"), "my-queue-fifo-2");
        assert_eq!(unique(&mut t, "B", "///"), "unnamed");
        assert!(kermanich_file::valid_name(&unique(&mut t, "B", &"x-".repeat(80))));
    }
    #[test]
    fn secrets_stay_out_of_files() {
        use base64::{Engine, prelude::BASE64_STANDARD};
        let script = BASE64_STANDARD.encode(format!("#!/bin/sh\nexport DB_PASSWORD={}\n", "x"));
        let t = |s: &str| Value::text(s);
        let pair = |n: &str, v: &str| Value::map([("Name", t(n)), ("Value", t(v))]);
        let env = Value::List(vec![pair("API_TOKEN", "x"), pair("A", "b")]);
        let v = Value::map([
            (
                "Environment",
                Value::map([("Variables", Value::map([("DB_PASSWORD", t("x")), ("MODE", t("x"))]))]),
            ),
            ("Containers", Value::List(vec![Value::map([("Environment", env)])])),
            ("UserData", t(&script)),
        ]);
        let all = secrets("AWS::Unknown::Thing", &v);
        let paths: Vec<&str> = all.iter().map(|x| x.0.as_str()).collect();
        assert_eq!(
            paths,
            ["Containers.0.Environment.0.Value", "Environment.Variables.DB_PASSWORD", "UserData"]
        );
    }
    #[test]
    fn only_telling_text_becomes_a_link_anywhere() {
        for t in ["vpc-0a1b2c3d4e5f6a7b8", "arn:aws:iam::1:role/x", "1234abcd-12ab-34cd-56ef-1234567890ab"] {
            assert!(telling(t), "{t}");
        }
        for t in ["main", "default", "eu-north-1", "log-group"] {
            assert!(!telling(t), "{t}");
        }
    }
}
