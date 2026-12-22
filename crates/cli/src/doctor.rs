//! Looks at this machine itself, so it also helps when the core does not run.
use crate::show::{Paint, clean};
use kermanich_courier::bao::{Bao, Health};
use kermanich_gitsync::trust::read_sources;
use kermanich_proto::{secrets, wire};
use serde_json::{Value as Json, json};
use std::path::Path;
use std::time::Duration;

#[derive(Clone, Copy, PartialEq)]
enum Grade {
    Good,
    Warning,
    Problem,
}
struct Finding {
    grade: Grade,
    what: String,
    text: String,
    next: String,
}

/// The report, and whether there is a problem.
pub async fn run(sockets: &Path, p: &Paint, as_json: bool) -> (String, bool) {
    let mut l: Vec<Finding> = Vec::new();
    let mut add = |grade, what: &str, text: String, next: &str| {
        l.push(Finding { grade, what: what.into(), text: clean(&text), next: next.into() })
    };
    use Grade::*;
    for u in kermanich_setup::units::all() {
        match kermanich_setup::is_active(u.name) {
            true => add(Good, u.name, "runs".into(), ""),
            false => add(Problem, u.name, "does not run".into(), &format!("journalctl -u {} -n 50", u.name)),
        }
    }
    for s in ["client.sock", "courier.sock", "engines/postgres.sock"] {
        let path = sockets.join(s);
        match std::os::unix::net::UnixStream::connect(&path) {
            Ok(_) => add(Good, s, "answers".into(), ""),
            Err(e) => add(
                Problem,
                s,
                format!("{}: {e}", path.display()),
                "kermanich doctor as root, then the log of the program",
            ),
        }
    }
    for d in ["/var/lib/kermanich", "/var/lib/kermanich-node", "/var/lib/openbao", "/var/log/openbao"] {
        // The folder may be closed to us, and its parent is on the same disk nearly always.
        let s = rustix::fs::statvfs(d)
            .or_else(|_| rustix::fs::statvfs(Path::new(d).parent().unwrap_or(Path::new("/"))));
        match s {
            Ok(s) => {
                let share = s.f_bavail * 100 / s.f_blocks.max(1);
                let text = format!("{share}% free, {} MiB", (s.f_bavail * s.f_frsize) >> 20);
                let next = "free some space: below 10% no new objects, below 5% only deletes";
                let grade = if share < 5 {
                    Problem
                } else if share < 10 {
                    Warning
                } else {
                    Good
                };
                add(grade, d, text, if grade == Good { "" } else { next });
            }
            Err(e) => add(Problem, d, e.to_string(), "kermanich setup"),
        }
    }
    match kermanich_setup::disk::shared() {
        Ok(l) if l.is_empty() => add(Good, "disk of the store", "programs do not use it".into(), ""),
        Ok(l) => add(
            Warning,
            "disk of the store",
            format!(
                "the store and programs share {}: a program that writes much slows every change",
                l.join(", ")
            ),
            "sudo kermanich setup --store-disk <an empty disk>",
        ),
        Err(why) => add(Warning, "disk of the store", why, ""),
    }
    for f in kermanich_setup::AUDIT {
        match std::fs::metadata(f) {
            Ok(m) if m.len() > 256 << 20 => add(
                Warning,
                f,
                format!("{} MiB, so rotation does not work", m.len() >> 20),
                "systemctl status kermanich-audit.timer",
            ),
            Ok(m) => add(Good, f, format!("{} MiB", m.len() >> 20), ""),
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                add(Warning, f, "only root can look at it".into(), "sudo kermanich doctor")
            }
            Err(e) => add(Problem, f, format!("{e}. OpenBao needs a place for its audit"), "kermanich setup"),
        }
    }
    let limit = Duration::from_secs(3);
    match tokio::time::timeout(limit, Bao::new(kermanich_setup::SOCKET).health()).await {
        Ok(Ok(Health::Active)) => add(Good, "OpenBao", "unlocked".into(), ""),
        // With several members only one of them answers, and the others pass requests on to it.
        Ok(Ok(Health::Standby)) => add(Good, "OpenBao", "unlocked, and another member leads".into(), ""),
        Ok(Ok(h)) => add(Problem, "OpenBao", format!("{h:?}"), "journalctl -u openbao -n 50"),
        Ok(Err(e)) => add(Problem, "OpenBao", e.text, "systemctl status openbao, and look as root"),
        Err(_) => add(Problem, "OpenBao", "does not answer".into(), "look at the space for its audit files"),
    }
    let path = sockets.join("courier.sock");
    let ask = wire::call::<_, secrets::Reply>(&path, &secrets::Request::Health);
    match tokio::time::timeout(limit, ask).await {
        Ok(Ok(secrets::Reply::Health(Ok(t)))) => add(Good, "courier", t, ""),
        Ok(Ok(secrets::Reply::Health(Err(f)))) | Ok(Err(f)) => add(Problem, "courier", f.text, &f.fix),
        _ => add(Problem, "courier", "does not answer".into(), "journalctl -u kermanich-courier -n 50"),
    }
    let file = "/etc/kermanich/sources.yaml";
    match std::fs::read(file).map_err(|e| format!("{file}: {e}")).and_then(|t| read_sources(file, &t)) {
        Ok(s) if s.is_empty() => {
            add(Warning, "sources", "no repository is trusted".into(), "kermanich setup --source <address>")
        }
        Ok(s) => add(Good, "sources", format!("{} trusted repositories", s.len()), ""),
        Err(e) => add(Problem, "sources", e, "correct the file"),
    }
    match kermanich_setup::backup::doctor() {
        Ok(Some(t)) => add(Good, "backup", t, ""),
        Ok(None) => {
            add(Warning, "backup", "no backup is set up".into(), "kermanich backup setup --to <place>")
        }
        Err(f) => add(Problem, "backup", f.text, &f.fix),
    }
    if Path::new(kermanich_setup::RECOVERY).exists() {
        let next = format!("write {} down, keep it elsewhere, and delete it here", kermanich_setup::RECOVERY);
        add(Warning, "recovery", "the recovery data is still on this machine".into(), &next);
    }

    let bad = l.iter().any(|f| f.grade == Problem);
    let word = |g| match g {
        Good => "ok",
        Warning => "warning",
        Problem => "problem",
    };
    if as_json {
        let j: Vec<Json> = l
            .iter()
            .map(|f| json!({"what": f.what, "state": word(f.grade), "text": f.text, "next": f.next}))
            .collect();
        return (format!("{:#}\n", Json::from(j)), bad);
    }
    let mut t = String::new();
    for f in &l {
        let w = format!("{:8}", word(f.grade));
        let w = match f.grade {
            Good => p.good(&w),
            Warning => p.warn(&w),
            Problem => p.bad(&w),
        };
        t += &format!("{w} {}: {}\n", f.what, f.text);
        if !f.next.is_empty() {
            t += &format!("         next: {}\n", f.next);
        }
    }
    (t, bad)
}
