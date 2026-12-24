//! `import aws`, `status aws` and `doctor aws`.
use crate::{ask, show::clean, terraform::HandOver, unexpected, usage};
use kermanich_proto::{
    Fault,
    client::{Reply, Request},
    cloud::{CloudReply, CloudRequest, ImportReport, Place, Role, RoleCheck, same_identifier},
    wire,
};
use serde_json::{Value as Json, json};
use std::{
    collections::BTreeMap,
    path::{Component, Path},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

type Out = Result<(String, u8), Fault>;

async fn cloud(r: CloudRequest, seconds: f32) -> Result<CloudReply, Fault> {
    match ask(Request::Cloud(r), seconds).await? {
        Reply::Cloud(r) => Ok(r),
        _ => Err(unexpected()),
    }
}
/// Only AWS so far.
fn known(cloud: &str) -> Result<(), Fault> {
    (cloud == "aws").then_some(()).ok_or_else(|| usage(format!("`{cloud}`: only `aws` can be used here")))
}
fn at(p: &Place) -> String {
    clean(&format!("{} {} {}", p.cloud, p.account, p.region))
}
pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}
fn ago(ms: u64) -> String {
    let s = Duration::from_millis(now().saturating_sub(ms)).as_secs();
    match s {
        0..120 => format!("{s} s ago"),
        120..7200 => format!("{} min ago", s / 60),
        _ => format!("{} h ago", s / 3600),
    }
}

/// Writes a new target. Nothing that exists is changed.
pub async fn import(place: Place, to: &Path, kinds: Vec<String>, from: Option<&Path>, as_json: bool) -> Out {
    known(&place.cloud)?;
    let folder = to.to_str().ok_or_else(|| usage("the folder's name is not readable text"))?.to_owned();
    if std::fs::read_dir(to).is_ok_and(|mut d| d.next().is_some()) {
        return Err(usage(format!("{folder} is not empty")).fix("name a new folder"));
    }
    let name = folder.trim_matches('/').rsplit('/').next().unwrap_or_default().to_owned();
    let beside = [format!("{name}-leave-terraform.sh"), format!("{name}-back-to-terraform.tf")];
    let state = match from {
        None => None,
        Some(f) => {
            if let Some(b) = beside.iter().find(|b| Path::new(b).exists()) {
                return Err(usage(format!("{b} exists already")).fix("move it away, or go to another folder"));
            }
            let bad = |e: std::io::Error| Fault::new("CannotRead", format!("{}: {e}", f.display()));
            let text = if f == Path::new("-") {
                std::io::read_to_string(std::io::stdin())
            } else {
                std::fs::read_to_string(f)
            };
            Some(crate::terraform::read(&text.map_err(bad)?, &place)?)
        }
    };
    let only = state.as_ref().map(crate::terraform::State::wanted).unwrap_or_default();
    if state.is_some() && only.is_empty() {
        return Err(usage("nothing in this state can be taken over in this account and region"));
    }
    // A core from before does not know `only`. Then at least the kinds are the right ones.
    let mut kinds = kinds;
    kinds.extend(only.iter().map(|o| o.0.clone()));
    kinds.dedup();
    // An account with thousands of objects takes a while, and reading again costs nothing but calls.
    let q = Request::Cloud(CloudRequest::Import { place, folder: folder.clone(), kinds, only: only.clone() });
    let socket = crate::sockets().join("client.sock");
    let mut answers = wire::ask::<_, Reply>(&socket, &q).await.map_err(crate::advice)?;
    let mut r = ImportReport::default();
    while let Some(a) = answers.next().await.map_err(crate::advice)? {
        match a {
            Reply::Cloud(CloudReply::Import(part)) => r.add(*part),
            _ => return Err(unexpected()),
        }
    }
    let more = |i: &kermanich_proto::cloud::Imported| {
        !only.iter().any(|(k, id)| *k == i.kind && same_identifier(id, &i.identifier))
    };
    if state.is_some() && r.imported.iter().any(more) {
        return Err(Fault::new(
            "OldCore",
            "the core is older than this program and cannot choose single objects",
        )
        .fix("kermanich upgrade"));
    }
    let broken = |e: std::io::Error| Fault::new("CannotWrite", format!("{folder}: {e}"));
    let inside = format!("{}/", folder.trim_matches('/'));
    for (name, text) in &r.files {
        let name = name.strip_prefix(&inside).unwrap_or(name);
        // Names in an account are chosen by whoever may write there, and they end up in file names.
        let safe = Path::new(name).components().all(|c| matches!(c, Component::Normal(_)));
        if !safe || name.is_empty() {
            return Err(Fault::new("BadName", format!("the core gave the file name `{}`", clean(name))));
        }
        let file = to.join(name);
        std::fs::create_dir_all(file.parent().unwrap_or(to)).map_err(broken)?;
        std::fs::write(&file, text).map_err(broken)?;
    }
    let bad = !r.not_empty.is_empty() || !r.unreadable.is_empty();
    let hands = state.map(|s| s.hand_over(&r));
    if let Some(h) = hands.as_ref().filter(|h| !h.goes.is_empty()) {
        for (file, text) in beside.iter().zip([h.leave(&folder), h.back(&folder)]) {
            std::fs::write(file, text)
                .map_err(|e| Fault::new("CannotWrite", format!("{}: {e}", clean(file))))?;
        }
    }
    let text = match (&hands, as_json) {
        (h, true) => report_json(&r, h.as_ref(), &beside),
        (None, false) => report(&r, &folder),
        (Some(h), false) => report(&r, &folder) + &handed(h, &folder, &beside),
    };
    Ok((text, bad as u8))
}
/// What changes hands, and the steps after it.
fn handed(h: &HandOver, folder: &str, beside: &[String; 2]) -> String {
    let mut o = String::from("\n");
    let (parts, whole): (Vec<_>, Vec<_>) = h.goes.iter().partition(|g| g.part);
    for (title, l) in [("From Terraform to kermanich", whole), ("Goes along, as a part of these", parts)] {
        if !l.is_empty() {
            o += &format!("{title}: {}\n", l.len());
            l.iter().for_each(|g| o += &format!("  {}: {}\n", clean(&g.address), clean(&g.to)));
        }
    }
    if !h.stays.is_empty() {
        o += &format!("Stays in Terraform: {}\n", h.stays.len());
        h.stays.iter().for_each(|(a, why)| o += &format!("  {}: {}\n", clean(a), clean(why)));
        o += "If one of these sets something on an object above, leave that object to Terraform as well: delete it \
              from the files and from the script. Never let both write the same object.\n";
    }
    if h.goes.is_empty() {
        return o;
    }
    let folder = clean(folder);
    o + &format!(
        "\nNothing has changed hands yet. Next:\n\
         1. kermanich plan {folder}\n   It has to say that nothing changes. Then apply it. kermanich only looks, and \
         Terraform goes on as before.\n\
         2. After some days: kermanich status aws\n   Differences that nobody made are a fault of ours. Leave these \
         objects to Terraform.\n\
         3. {}\n   It takes them out of the state of Terraform. How stands at its top.\n\
         4. Write `manage: true` into {folder}/target.yaml, plan and apply. The plan names only the account. Our tags \
         are the first thing that is written.\n\
         The way back is in {}.\n",
        clean(&beside[0]),
        clean(&beside[1])
    )
}
fn report_json(r: &ImportReport, h: Option<&HandOver>, beside: &[String; 2]) -> String {
    let pairs = |l: &[(String, String)]| -> Json { l.iter().map(|(a, b)| json!([a, b])).collect() };
    let mut j = json!({
        "files": r.files.iter().map(|f| &f.0).collect::<Vec<_>>(),
        "imported": r.imported.iter().map(|i| json!({"kind": i.kind, "name": i.name, "identifier": i.identifier})).collect::<Vec<_>>(),
        "unreadable": pairs(&r.unreadable), "notListed": pairs(&r.not_listed),
        "madeByCloud": pairs(&r.made_by_cloud), "others": pairs(&r.others),
        "cannotCheck": pairs(&r.cannot_check), "notEmpty": pairs(&r.not_empty), "secrets": pairs(&r.secrets),
    });
    if let Some(h) = h {
        let one = |g: &crate::terraform::Goes| json!({"address": g.address, "object": g.to, "part": g.part});
        j["terraform"] = json!({
            "goes": h.goes.iter().map(one).collect::<Vec<_>>(),
            "stays": pairs(&h.stays),
            "scripts": if h.goes.is_empty() { &[][..] } else { &beside[..] },
        });
    }
    format!("{j:#}\n")
}
fn report(r: &ImportReport, folder: &str) -> String {
    let mut o = format!("{} objects in {} files in {folder}\n", r.imported.len(), r.files.len());
    let mut part = |title: &str, l: &[(String, String)]| {
        if !l.is_empty() {
            o += &format!("\n{title}: {}\n", l.len());
            l.iter().for_each(|(a, b)| o += &format!("  {}: {}\n", clean(a), clean(b)));
        }
    };
    part("Not as read, which is a mistake of this program. Do not apply", &r.not_empty);
    part(
        "Looks like a secret and is not in the files. Move the value into a secret store and import again, or write the object by hand",
        &r.secrets,
    );
    part("Could not be read", &r.unreadable);
    part("Managed already, by the installation that is named, and left out", &r.others);
    part("Made by AWS itself and left out", &r.made_by_cloud);
    part("Nobody can check these fields, because AWS does not show them", &r.cannot_check);
    // Hundreds of kinds cannot be listed, or may not. So the reasons are counted.
    let mut why: BTreeMap<String, Vec<&str>> = BTreeMap::new();
    r.not_listed.iter().for_each(|(k, w)| why.entry(clean(w)).or_default().push(k));
    if !why.is_empty() {
        o += &format!("\nKinds that were not looked for: {} (all of them with --json)\n", r.not_listed.len());
    }
    let mut why: Vec<_> = why.into_iter().collect();
    why.sort_by_key(|w| std::cmp::Reverse(w.1.len()));
    for (w, kinds) in why.iter().take(10) {
        o += &format!("  {} such as {}: {w}\n", kinds.len(), clean(kinds[0]));
    }
    if why.len() > 10 {
        o += &format!("  and {} other reasons\n", why.len() - 10);
    }
    if r.not_empty.is_empty() {
        o += "\nA plan of these files changes nothing in the account. The target only looks (`manage: false`).\n";
    }
    o
}

pub async fn status(name: &str, as_json: bool) -> Out {
    known(name)?;
    let s = match cloud(CloudRequest::Status, 20.0).await? {
        CloudReply::Status(s) => s,
        _ => return Err(unexpected()),
    };
    if as_json {
        let j = json!({
            "accounts": s.accounts.iter().map(|a| json!({"account": a.place.account, "region": a.place.region, "folder": a.folder, "manage": a.manage, "correct": a.correct, "objects": a.objects, "oldestLook": a.oldest_look, "missingShares": a.missing})).collect::<Vec<_>>(),
            "budgets": s.budgets.iter().map(|b| json!({"account": b.place.account, "region": b.place.region, "api": b.api, "perSecond": b.rate_milli as f64 / 1000.0, "calls": b.calls, "throttled": b.throttled, "waiting": b.waiting, "waitedMs": b.waited_ms})).collect::<Vec<_>>(),
            "drift": s.drift.iter().map(|(o, l, n)| json!({"object": o, "corrected": n, "paths": l.iter().map(|d| &d.path).collect::<Vec<_>>()})).collect::<Vec<_>>(),
            "strays": s.strays.iter().map(|s| json!({"account": s.place.account, "region": s.place.region, "what": s.what, "object": s.object, "since": s.since})).collect::<Vec<_>>(),
            "swept": s.swept.iter().map(|s| json!({"account": s.place.account, "region": s.place.region, "at": s.at, "tried": s.tried, "error": s.error})).collect::<Vec<_>>(),
        });
        return Ok((format!("{j:#}\n"), 0));
    }
    let mut o = String::new();
    if s.accounts.is_empty() {
        o += "no target names an account\n";
    }
    for a in &s.accounts {
        let does = match (a.manage, a.correct) {
            (false, _) => "only looks",
            _ if !a.missing.is_empty() => "manages only where there is a share",
            (true, false) => "manages, reports drift",
            (true, true) => "manages, corrects drift",
        };
        let look = match a.oldest_look {
            _ if a.objects == 0 => "nothing to look at".into(),
            0 => "not all of them looked at yet".into(),
            t => format!("oldest look {}", ago(t)),
        };
        o += &format!("{}  {}  {does}  {} objects, {look}\n", at(&a.place), clean(&a.folder), a.objects);
        for c in &a.missing {
            o += &format!(
                "  a share is missing, so nothing is changed there. An owner of / gives it: {}\n",
                clean(c)
            );
        }
    }
    if !s.budgets.is_empty() {
        o += "\nCalls\n";
    }
    for b in &s.budgets {
        o += &format!(
            "  {}  {}: {:.1} a second allowed, {} made, {} refused as too many, {} wait, {:.0} s waited in all\n",
            at(&b.place),
            clean(&b.api),
            b.rate_milli as f64 / 1000.0,
            b.calls,
            b.throttled,
            b.waiting,
            b.waited_ms as f64 / 1000.0
        );
    }
    if !s.drift.is_empty() {
        o += "\nChanged outside\n";
    }
    for (object, l, n) in &s.drift {
        let paths: Vec<String> = l.iter().map(|d| clean(&d.path)).collect();
        let fixed = if *n > 0 { format!(", corrected {n} times today") } else { String::new() };
        o += &format!("  {}: {}{fixed}\n", clean(object), paths.join(", "));
    }
    if !s.strays.is_empty() {
        o += "\nCarries our mark, but no object knows it. Never deleted by itself\n";
    }
    for x in &s.strays {
        o += &format!(
            "  {}  {} of {}, since {}\n",
            at(&x.place),
            clean(&x.what),
            clean(&x.object),
            ago(x.since)
        );
    }
    // An empty list of strays says nothing if nobody could look.
    if !s.accounts.is_empty() {
        o += "\nLooked for things that no object knows\n";
    }
    let places: std::collections::BTreeSet<_> = s.accounts.iter().map(|a| &a.place).collect();
    for p in places {
        let row = s.swept.iter().find(|x| x.place == *p);
        let when = match row {
            Some(x) if x.at > 0 => ago(x.at),
            _ => "never".into(),
        };
        o += &format!("  {}  {when}", at(p));
        if let Some(x) = row.filter(|x| !x.error.is_empty()) {
            o += &format!(". The last try failed {}: {}", ago(x.tried), clean(&x.error));
        }
        o += "\n";
    }
    Ok((o, 0))
}

pub async fn doctor(name: &str, place: Option<Place>, as_json: bool) -> Out {
    known(name)?;
    let l = match cloud(CloudRequest::Doctor { place }, 600.0).await? {
        CloudReply::Doctor(l) => l,
        _ => return Err(unexpected()),
    };
    let CloudReply::Status(s) = cloud(CloudRequest::Status, 20.0).await? else { return Err(unexpected()) };
    let manages = |p: &Place| s.accounts.iter().any(|a| a.manage && a.place == *p);
    // Reading is the first step, and somebody may want to stay there.
    let reads_only = |c: &RoleCheck| {
        let refused = c.problem.as_ref().is_some_and(|p| p.code == "RoleRefused");
        let reader = l.iter().any(|r| r.place == c.place && r.role == Role::Reader && r.problem.is_none());
        c.role == Role::Writer && refused && reader && !manages(&c.place)
    };
    let bad = l.iter().any(|c| (c.problem.is_some() || !c.missing.is_empty()) && !reads_only(c));
    if as_json {
        let one = |c: &RoleCheck| json!({"account": c.place.account, "region": c.place.region, "role": word(c.role), "problem": c.problem.as_ref().map(|p| &p.text), "missing": c.missing});
        return Ok((format!("{:#}\n", l.iter().map(one).collect::<Json>()), bad as u8));
    }
    if l.is_empty() {
        return Ok(("no target names an account\n".into(), 0));
    }
    let mut o = String::new();
    for c in &l {
        let who = format!("{} {}", at(&c.place), word(c.role));
        match &c.problem {
            Some(_) if reads_only(c) => {
                o += &format!(
                    "{who}: not allowed, so nothing can be changed. To allow it:\n  kermanich cloud connect aws \
                     --account {} --region {} --write\n",
                    clean(&c.place.account),
                    clean(&c.place.region)
                );
            }
            Some(p) => {
                o += &format!("{who}: {}\n", clean(&p.text));
                if !p.fix.is_empty() {
                    o += &format!("  next: {}\n", clean(&p.fix));
                }
            }
            None if c.missing.is_empty() => o += &format!("{who}: has all rights that are needed\n"),
            None => {
                o += &format!(
                    "{who}: {} rights are missing. If `kermanich cloud connect` made the role, run it again with \
                     `--from <folder>` and apply the new file. If you made it, add this policy:\n",
                    c.missing.len()
                );
                o += &format!("{:#}\n", policy(&c.missing));
            }
        }
    }
    Ok((o, bad as u8))
}
fn word(r: Role) -> &'static str {
    match r {
        Role::Reader => "reader",
        Role::Writer => "writer",
    }
}
fn policy(missing: &[String]) -> Json {
    json!({"Version": "2012-10-17", "Statement": [{"Effect": "Allow", "Action": missing, "Resource": "*"}]})
}
