//! From `pod` and `uses` to what a node gets. The same input always gives the same version.
use crate::{courier, db::View, refs};
use kermanich_model::{Answer, Condition, Id, Object, State, Value, units};
use kermanich_proto::{
    engine::Connection,
    node::{self, Assignment, EnvValue, FileContent, Mount, Probe, Restart},
    secrets::VersionRef,
    wire,
};
use kermanich_types::pod;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone)]
pub struct Compiled {
    pub template: Assignment,
    pub cpu_milli: u64,
    pub memory: u64,
    /// Volumes that this workload writes to.
    pub writes: Vec<Id>,
}
/// Why a workload cannot start now. `later`: it waits for something that may still come.
#[derive(Clone, Debug, PartialEq)]
pub struct Blocked {
    pub text: String,
    pub later: bool,
}
fn wait<T>(text: impl Into<String>) -> Result<T, Blocked> {
    Err(Blocked { text: text.into(), later: true })
}
fn wrong<T>(text: impl Into<String>) -> Result<T, Blocked> {
    Err(Blocked { text: text.into(), later: false })
}

/// `shop.laptop.internal` for `/shop`: namespace parts, innermost first.
pub fn domain(path: &str, installation: &str) -> String {
    let mut parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    parts.reverse();
    parts.push(installation);
    format!("{}.internal", parts.join("."))
}
pub fn variable(prefix: &str, key: &str) -> String {
    let key: String =
        key.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_uppercase() } else { '_' }).collect();
    format!("{prefix}_{key}")
}
fn plain(v: &Value) -> Option<String> {
    Some(match v {
        Value::Text(s) | Value::Decimal(s) => s.clone(),
        Value::Int(i) => i.to_string(),
        Value::Bool(b) => b.to_string(),
        _ => return None,
    })
}
pub fn base64(s: &str) -> Option<Vec<u8>> {
    let s: Vec<u8> = s.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    let body = s.strip_suffix(b"==").or_else(|| s.strip_suffix(b"=")).unwrap_or(&s);
    if !s.len().is_multiple_of(4) || body.len() % 4 == 1 {
        return None;
    }
    let (mut out, mut acc, mut bits) = (Vec::new(), 0u32, 0);
    for b in body {
        let d = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        (acc, bits) = (acc << 6 | u32::from(d), bits + 6);
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}
fn typed_file(name: &str, data: &Value) -> Result<Vec<u8>, Blocked> {
    if name.ends_with(".json") {
        let j = data.to_json().or_else(|e| wrong(format!("the file {name}: {e}")))?;
        return Ok(format!("{j:#}\n").into_bytes());
    }
    Ok(kermanich_file::write(data, None).into_bytes())
}
/// The content of one entry of `files` in a `Config`.
pub fn config_file(name: &str, f: &Value) -> Result<Vec<u8>, Blocked> {
    match (f.get("data"), f.get("text").and_then(Value::as_text), f.get("bytes").and_then(Value::as_text)) {
        (Some(d), None, None) => typed_file(name, d),
        (None, Some(t), None) => Ok(t.as_bytes().to_vec()),
        (None, None, Some(b)) => match base64(b) {
            Some(b) => Ok(b),
            None => wrong(format!("the file {name} is not valid base64")),
        },
        _ => wrong(format!("the file {name} needs exactly one of data, text and bytes")),
    }
}

/// What one `uses` entry gives: keys with values, or files, or a disk.
struct Given {
    keys: BTreeMap<String, Value>,
    files: BTreeMap<String, Vec<u8>>,
    volume: Option<Id>,
    /// Server and folder, if that volume is no disk.
    shared: Option<(String, String)>,
    /// Goes into the version, so that a new version of the used object makes a new version here.
    stamp: Value,
}
fn secret_keys(o: &Object) -> BTreeMap<String, Value> {
    let version = courier::version(o);
    let src = o.spec.get("source");
    let generated =
        src.and_then(|s| s.get("generate.keys")).and_then(Value::as_map).into_iter().flat_map(|m| m.keys());
    let imported = src.and_then(|s| s.get("import.keys")).and_then(Value::as_list).unwrap_or_default();
    generated
        .cloned()
        .chain(imported.iter().filter_map(|k| k.as_text().map(str::to_owned)))
        .map(|key| (key.clone(), Value::Secret { secret: o.id.clone(), version, key }))
        .collect()
}
/// Whether `access` of a used object lets this workload in as `role`. Whoever stands in the list gets what
/// stands there and no more. Several entries add up. Whoever does not stand there gets what is [`open`].
pub fn may(used: &Object, who: &str, role: &str) -> bool {
    // Who may read a login may also pull with it, but not the other way round.
    let enough = |r: &str| r == role || role == "pull" && r == "read";
    let mut mine = refs::access(&used.spec).filter(|(to, _)| *to == who).peekable();
    match mine.peek() {
        Some(_) => mine.any(|(_, r)| enough(r)),
        None => open(used, role),
    }
}
/// What everybody in the namespace may without standing in the list. Whoever may change tables, or read the
/// backups of another object, is always named.
fn open(used: &Object, role: &str) -> bool {
    used.kind != "Secret" && !["owner", "restore"].contains(&role)
}
/// The same for a program that runs already. Until 0.2 an entry took nothing away, so one for `reader` may
/// stand beside a program that uses `app`. An upgrade alone must not stop it, or its next `Job`: `plan` and
/// `apply` refuse such files, and so it ends with the next change of them.
fn still(used: &Object, who: &str, role: &str) -> bool {
    may(used, who, role) || open(used, role)
}
/// Programs that go on with a role only because they had it before the rule: until the next applied plan.
/// It is worked out when somebody asks, so nothing has to be cleaned up later.
pub fn until_the_next_plan(v: &View, used: &Object, now: u64) -> Vec<Condition> {
    if used.kind == "Secret" || used.state != State::Wanted {
        return vec![];
    }
    let label = used.label();
    let named: BTreeSet<&str> = refs::access(&used.spec).map(|(to, _)| to).collect();
    let mut out: BTreeMap<String, Condition> = BTreeMap::new();
    for who in named {
        let Some(o) = v.named(&used.namespace, who) else { continue };
        for (path, _) in refs::uses(&o.kind, &o.spec).into_iter().filter(|(_, to)| *to == label) {
            let (role, _) = crate::plan::role_at(&o, &path, &used.kind);
            if may(used, who, role) || !still(used, who, role) {
                continue;
            }
            let name = format!("OldRight {who} {role}");
            out.insert(
                name.clone(),
                Condition {
                    name,
                    answer: Answer::Yes,
                    reason: "NotInAccess".into(),
                    text: format!(
                        "{who} uses `{role}`, and `access` does not give it. It goes on until the next applied plan"
                    ),
                    fix: format!(
                        "add `{{to: {who}, role: {role}}}` to `access` of {label}, or write another role in its `uses`"
                    ),
                    since: now,
                },
            );
        }
    }
    out.into_values().collect()
}
fn connection_of<'a>(
    c: &'a Connection,
    used: &Object,
    who: &str,
    role: Option<&str>,
) -> Result<&'a BTreeMap<String, Value>, Blocked> {
    let role = role.unwrap_or(&c.default_role);
    if !still(used, who, role) {
        return wrong(format!(
            "{} does not give {who} access as `{role}`. Add it to its `access`",
            used.label()
        ));
    }
    match c.roles.get(role) {
        Some(r) => Ok(r),
        None => wrong(format!("{} has no access role `{role}`", used.label())),
    }
}
fn given(v: &View, o: &Object, label: &str, role: Option<&str>) -> Result<Given, Blocked> {
    let Some(used) = v.named(&o.namespace, label) else { return wait(format!("{label} does not exist yet")) };
    if used.state != State::Wanted && used.state != State::Detached {
        return wait(format!("{label} is being deleted"));
    }
    let mut g = Given {
        keys: BTreeMap::new(),
        files: BTreeMap::new(),
        volume: None,
        shared: None,
        stamp: Value::Null,
    };
    let because = || used.condition("Ready").map_or("it has just been created".into(), |c| c.text.clone());
    match used.kind.as_str() {
        "Config" => {
            for (k, x) in used.spec.get("values").and_then(Value::as_map).into_iter().flatten() {
                g.keys.insert(k.clone(), x.clone());
            }
            for (n, f) in used.spec.get("files").and_then(Value::as_map).into_iter().flatten() {
                g.files.insert(n.clone(), config_file(n, f)?);
            }
        }
        "Secret" => {
            if !may(&used, &o.label(), "read") {
                return wrong(format!("{label} does not give {} access. Add it to its `access`", o.label()));
            }
            if courier::version(&used) == 0 {
                return wait(format!("waits for {label}: {}", because()));
            }
            g.keys = secret_keys(&used);
        }
        "Volume" => {
            if v.work(&used.id).connection.is_none() {
                return wait(format!("waits for {label}: {}", because()));
            }
            g.volume = Some(used.id.clone());
            g.shared = crate::builtin::volume::shared(&used.spec);
        }
        _ => {
            let w = v.work(&used.id);
            let Some(c) = &w.connection else { return wait(format!("waits for {label}: {}", because())) };
            g.keys = connection_of(c, &used, &o.label(), role)?.clone();
        }
    }
    let files = g.files.iter().map(|(k, b)| (k.clone(), Value::Bytes(b.clone())));
    g.stamp = Value::List(vec![used.id.as_str().into(), Value::Map(g.keys.clone()), Value::map(files)]);
    Ok(g)
}

/// CPU and memory that one copy reserves.
pub fn size(spec: &Value) -> (u64, u64) {
    let Ok((pod, _)) = pod::read(spec) else { return (0, 0) };
    pod.containers.values().map(|c| reserved(&c.resources)).fold((0, 0), |a, b| (a.0 + b.0, a.1 + b.1))
}
fn reserved(r: &pod::Resources) -> (u64, u64) {
    (r.cpu.cpu_milli().unwrap_or(100), r.memory.bytes().unwrap_or(128 << 20))
}
pub fn compile(v: &View, o: &Object, installation: &str) -> Result<Compiled, Blocked> {
    let (pod, uses) = match pod::read(&o.spec) {
        Ok(x) => x,
        Err(p) => return wrong(p.iter().map(ToString::to_string).collect::<Vec<_>>().join("; ")),
    };
    identity(v, o)?;
    let path = v.path(&o.namespace);
    let mut containers = Vec::new();
    let (mut mounts, mut shared, mut writes) = (Vec::new(), Vec::new(), Vec::new());
    let mut secrets: BTreeSet<VersionRef> = BTreeSet::new();
    let mut stamps = vec![o.spec.get("pod").cloned().unwrap_or_default()];
    type Extra = (Vec<(String, EnvValue)>, Vec<node::File>);
    let mut extra: BTreeMap<String, Extra> = BTreeMap::new();
    let ns_of = |id: &Id| v.object(id).map(|s| s.namespace);
    let mut secret_ref = |secret: &Id, version: u64| -> Result<VersionRef, Blocked> {
        let Some(namespace) = ns_of(secret) else { return wait("a secret it needs does not exist") };
        let what = VersionRef { namespace, secret: secret.clone(), version };
        secrets.insert(what.clone());
        Ok(what)
    };
    let mut env_value = |x: &Value, at: &str| -> Result<EnvValue, Blocked> {
        match x {
            Value::Secret { secret, version, key } => {
                Ok(EnvValue::Secret { what: secret_ref(secret, *version)?, key: key.clone() })
            }
            x => match plain(x) {
                Some(s) => Ok(EnvValue::Text(s)),
                None => wrong(format!("{at} is a list or a map and cannot be a variable")),
            },
        }
    };

    for u in &uses {
        let mut g = given(v, o, &u.to, u.access.as_deref())?;
        if let Some(only) = &u.only {
            if let Some(k) = only.iter().find(|k| !g.keys.contains_key(*k) && !g.files.contains_key(*k)) {
                return wrong(format!("{} has no `{k}`", u.to));
            }
            g.keys.retain(|k, _| only.contains(k));
            g.files.retain(|k, _| only.contains(k));
        }
        stamps.push(g.stamp);
        let users: Vec<&String> = match &u.container {
            Some(c) => vec![c],
            None => pod.containers.keys().collect(),
        };
        for c in users {
            let e = extra.entry(c.clone()).or_default();
            if let Some(p) = &u.prefix {
                for (k, x) in &g.keys {
                    e.0.push((variable(p, k), env_value(x, &format!("`{k}` of {}", u.to))?));
                }
            }
            let Some(at) = &u.at else { continue };
            if let (Some(volume), Some((server, from))) = (&g.volume, &g.shared) {
                shared.push(node::Shared {
                    volume: volume.clone(),
                    container: c.clone(),
                    path: at.clone(),
                    read_only: u.read_only,
                    server: server.clone(),
                    from: from.clone(),
                });
                continue;
            }
            if let Some(volume) = &g.volume {
                let m = Mount {
                    volume: volume.clone(),
                    container: c.clone(),
                    path: at.clone(),
                    read_only: u.read_only,
                };
                mounts.push(m);
                if !u.read_only && !writes.contains(volume) {
                    writes.push(volume.clone());
                }
                continue;
            }
            for (name, b) in &g.files {
                e.1.push(node::File { path: format!("{at}/{name}"), content: FileContent::Plain(b.clone()) });
            }
            // Keys of a `Config` are variables; only its `files` are files.
            for (k, x) in g.keys.iter().filter(|_| !u.to.starts_with("Config/")) {
                let content = match env_value(x, k)? {
                    EnvValue::Secret { what, key } => FileContent::Secret { what, key },
                    EnvValue::Text(t) | EnvValue::Own(t) => FileContent::Plain(t.into_bytes()),
                };
                e.1.push(node::File { path: format!("{at}/{k}"), content });
            }
        }
    }

    let logins = pod.logins.iter().map(|l| login(v, o, l)).collect::<Result<Vec<_>, _>>()?;
    let (mut cpu_milli, mut memory, mut grace) = (0, 0, 30_000);
    for (name, c) in &pod.containers {
        let (more_env, more_files) = extra.remove(name).unwrap_or_default();
        let mut env = Vec::new();
        for (k, e) in &c.env {
            let x = match e {
                pod::Env::Text(s) => EnvValue::Text(s.clone()),
                pod::Env::Bool(b) => EnvValue::Text(b.to_string()),
                pod::Env::Int(i) => EnvValue::Text(i.to_string()),
                pod::Env::Own(w) => EnvValue::Own(w.own.clone()),
                pod::Env::From(f) => {
                    let g = given(v, o, &f.from, None)?;
                    let Some(x) = g.keys.get(&f.key) else {
                        return wrong(format!("{} has no `{}`", f.from, f.key));
                    };
                    stamps.push(x.clone());
                    env_value(x, k)?
                }
            };
            env.push((k.clone(), x));
        }
        env.extend(more_env);
        let mut seen = BTreeSet::new();
        if let Some((k, _)) = env.iter().find(|(k, _)| !seen.insert(k.clone())) {
            return wrong(format!("two sources give the variable {k} to the container {name}"));
        }
        let mut files = Vec::new();
        for (p, f) in &c.files {
            let b = match (&f.data, &f.text) {
                (Some(d), _) => typed_file(p, &d.0)?,
                (_, t) => t.clone().unwrap_or_default().into_bytes(),
            };
            files.push(node::File { path: p.clone(), content: FileContent::Plain(b) });
        }
        files.extend(more_files);
        let ports: Vec<node::Port> = c
            .ports
            .iter()
            .map(|(n, p)| node::Port { name: n.clone(), number: p.parts().0, udp: p.parts().1 })
            .collect();
        let check = |k: &Option<pod::Check>| k.as_ref().map(|k| check(k, &ports));
        let r = &c.resources;
        let (cpu, mem) = reserved(r);
        cpu_milli += cpu;
        memory += mem;
        if let Some(g) =
            c.stop.grace.as_deref().and_then(units::duration).filter(|_| c.role == pod::Role::Main)
        {
            grace = g;
        }
        containers.push(node::Container {
            name: name.clone(),
            role: match c.role {
                pod::Role::Setup => node::Role::Setup,
                pod::Role::Sidecar => node::Role::Sidecar,
                pod::Role::Main => node::Role::Main,
            },
            after: c.after.clone(),
            image: c.image.clone(),
            command: c.command.clone(),
            args: c.args.clone(),
            workdir: c.workdir.clone(),
            user: c.user.as_ref().and_then(pod::User::ids),
            env,
            files,
            scratch: c
                .scratch
                .iter()
                .map(|(p, s)| node::Scratch {
                    path: p.clone(),
                    name: s.name.clone().unwrap_or_else(|| scratch_name(name, p)),
                    bytes: s.size.as_deref().and_then(units::size).unwrap_or(1 << 30),
                    memory: s.memory,
                })
                .collect(),
            cpu_milli: cpu,
            cpu_max_milli: r.cpu_max.as_ref().and_then(pod::Amount::cpu_milli),
            memory_bytes: mem,
            processes: r.processes,
            started: check(&c.checks.started),
            ready: check(&c.checks.ready),
            stuck: check(&c.checks.stuck),
            stop_signal: c.stop.signal.clone(),
            relax: c.relax.iter().map(|r| r.allow.clone()).collect(),
            ports,
        });
    }
    // The mapping of ports is part of the version, the number that callers use is not.
    for p in o.spec.get("ports").and_then(Value::as_list).unwrap_or_default() {
        stamps.push(Value::List(vec![
            p.get("to").cloned().unwrap_or_default(),
            p.get("protocol").cloned().unwrap_or_default(),
        ]));
    }
    // Where the own disks of a numbered copy are, but not their size.
    for (name, d) in o.spec.get("volumes").and_then(Value::as_map).into_iter().flatten() {
        let field = |k: &str| d.get(k).cloned().unwrap_or_default();
        stamps.push(Value::List(vec![name.as_str().into(), field("mount"), field("container")]));
    }
    stamps.push(o.spec.get("uses").cloned().unwrap_or_default());
    let version = Value::List(stamps).digest()[..16].to_owned();
    let template = Assignment {
        copy: o.id.clone(),
        revision: 0,
        workload: o.label(),
        workload_id: o.id.clone(),
        search_domain: domain(&path, installation),
        namespace_path: path,
        version,
        restart: Restart::Always,
        containers,
        volumes: mounts,
        secrets: secrets.into_iter().collect(),
        grace_seconds: grace.div_ceil(1000) as u32,
        needs: [
            ("certificates", pod.identity.certificate),
            ("registry-logins", !logins.is_empty()),
            ("tokens", !pod.identity.tokens.is_empty()),
            ("shared-files", !shared.is_empty()),
        ]
        .into_iter()
        .filter(|(_, yes)| *yes)
        .map(|(n, _)| n.into())
        .collect(),
        shared,
        name: None,
        lasting_address: None,
        host: None,
        certificate: pod.identity.certificate,
        tokens: (pod.identity.tokens.iter())
            .map(|t| node::TokenFile { audience: t.audience.clone(), file: t.file.clone() })
            .collect(),
        logins,
    };
    let size = wire::encode(&template).map_or(usize::MAX, |b| b.len());
    if size > 8 << 20 {
        return wrong("the files and settings of one copy are larger than 8 MiB");
    }
    Ok(Compiled { template, cpu_milli, memory, writes })
}

/// A login for the registry of an image. The value has to be there, because a pull without it only fails.
fn login(v: &View, o: &Object, label: &str) -> Result<node::Login, Blocked> {
    let Some(s) = v.named(&o.namespace, label) else { return wait(format!("{label} does not exist yet")) };
    if s.state != State::Wanted {
        return wait(format!("{label} is being deleted"));
    }
    if !may(&s, &o.label(), "pull") {
        return wrong(format!("{label} does not give {} access. Add it to its `access`", o.label()));
    }
    let Some(registry) = s.spec.get("registry").and_then(Value::as_text) else {
        return wrong(format!("{label} has no `registry`, so it is no login for one"));
    };
    if courier::version(&s) == 0 {
        let why = s.condition("Ready").map_or("it has just been created".into(), |c| c.text.clone());
        return wait(format!("waits for {label}: {why}"));
    }
    let login_at = s.spec.get("loginAt").and_then(Value::as_text).map(str::to_owned);
    Ok(node::Login { registry: registry.into(), namespace: s.namespace.clone(), secret: s.id, login_at })
}
fn check(k: &pod::Check, ports: &[node::Port]) -> node::Check {
    let ms = |t: &Option<String>, d: u64| {
        t.as_deref().and_then(units::duration).unwrap_or(d).min(u32::MAX.into()) as u32
    };
    let port = match &k.port {
        Some(n) => ports.iter().find(|p| p.name == *n),
        None => ports.first(),
    }
    .map_or(0, |p| p.number);
    node::Check {
        probe: match (&k.http, &k.exec) {
            (Some(path), _) => Probe::Http { port, path: path.clone() },
            (_, Some(c)) => Probe::Exec { command: c.clone() },
            _ => Probe::Tcp { port },
        },
        every_ms: ms(&k.every, 5_000),
        timeout_ms: ms(&k.timeout, 2_000),
        failures: k.failures.unwrap_or(3),
        within_ms: ms(&k.within, 120_000),
    }
}

/// Whose name the certificates and tokens of its copies carry, if they get any.
pub fn identity(v: &View, o: &Object) -> Result<Option<Id>, Blocked> {
    let want = |k: &str| o.spec.get("pod").and_then(|p| p.get("identity")).and_then(|i| i.get(k)).cloned();
    let tokens = want("tokens").and_then(|t| Some(!t.as_list()?.is_empty())).unwrap_or(false);
    if want("certificate") != Some(Value::Bool(true)) && !tokens {
        return Ok(None);
    }
    let Some(to) = want("as").and_then(|a| a.as_text().map(str::to_owned)) else {
        return Ok(Some(o.id.clone()));
    };
    match v.named(&o.namespace, &to) {
        Some(i) if i.kind == "Identity" && i.state != State::Retiring => Ok(Some(i.id)),
        _ => wait(format!("{to} does not exist")),
    }
}

/// The assignment of one copy from its template.
pub fn assignment(t: &Assignment, c: &crate::db::CopyRow) -> Assignment {
    let mut a = t.clone();
    (a.copy, a.revision) = (c.id.clone(), c.revision);
    if let Some(s) = &c.slot {
        (a.name, a.lasting_address) = (Some(s.name.clone()), Some(s.address));
        a.needs.push("lasting-address".into());
        a.volumes.extend(s.mounts.iter().cloned());
    }
    if let Some(deadline_seconds) = c.deadline_seconds {
        a.restart = Restart::Never { deadline_seconds };
    }
    for k in &mut a.containers {
        k.env.retain(|(n, _)| !c.env.iter().any(|(m, _)| m == n));
        k.env.extend(c.env.iter().map(|(n, x)| (n.clone(), EnvValue::Text(x.clone()))));
    }
    a
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn small_parts() {
        assert_eq!(domain("/shop/payments", "laptop"), "payments.shop.laptop.internal");
        assert_eq!(variable("DB", "max.open-files"), "DB_MAX_OPEN_FILES");
        assert_eq!(base64("aGVsbG8="), Some(b"hello".to_vec()));
        assert_eq!(base64("aGk="), Some(b"hi".to_vec()));
        assert_eq!((base64("a"), base64("a*=="), base64("")), (None, None, Some(vec![])));
    }
}

/// Scratch space without a name belongs to one path of one container. Different paths never share
/// a name, and every name is one that the node takes as a file name.
fn scratch_name(container: &str, path: &str) -> String {
    let mut s = container.to_owned();
    for b in path.bytes() {
        match b {
            b'/' => s.push('.'),
            b'-' => s.push('-'),
            b if b.is_ascii_alphanumeric() => s.push(b.into()),
            b => s.push_str(&format!("_{b:02x}")),
        }
    }
    s
}

#[test]
fn scratch_names() {
    assert_eq!(scratch_name("main", "/var/run"), "main.var.run");
    assert_eq!(scratch_name("main", "/a.b _"), "main.a_2eb_20_5f");
}
