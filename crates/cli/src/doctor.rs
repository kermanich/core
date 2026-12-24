//! Looks at this machine itself, so it also helps when the core does not run.
use crate::show::{Paint, clean};
use kermanich_courier::bao::{Bao, Health, NO_LEADER};
use kermanich_file::known;
use kermanich_gitsync::trust::read_sources;
use kermanich_proto::{
    Fault,
    client::{Reply, Request},
    cloud::{BrokerReply, BrokerRequest},
    cluster::{ClusterReply, ClusterRequest, MemberView},
    secrets, wire,
};
use kermanich_setup::{units, upgrade};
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

/// Names in the setting files that nobody knows. `sources.yaml` has its own line above.
fn names(etc: &Path) -> Vec<Finding> {
    let restart = |file: &str| match file {
        "node.yaml" => "correct it, then: systemctl restart kermanich-node",
        "ui.yaml" => "correct it, then: systemctl restart kermanich-ui",
        "audit.yaml" => "correct it, then: systemctl restart kermanich-core",
        "accounts.yaml" => "correct it, then start kermanich-broker-aws again",
        "backup.yaml" => "kermanich backup setup writes this file",
        _ => "correct it. Until then nothing is applied from Git",
    };
    let mild = known::MILD.iter().map(|f| (f, Grade::Warning, "It does nothing"));
    let strict =
        known::STRICT.iter().map(|f| (f, Grade::Problem, "The whole file does not count because of it"));
    let mut out = vec![];
    for ((file, names), grade, then) in mild.chain(strict).filter(|f| f.0.0 != "sources.yaml") {
        let path = etc.join(file);
        let mut say = |grade, text, next: &str| {
            out.push(Finding { grade, what: "settings".into(), text, next: next.into() });
        };
        let text = match std::fs::read(&path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                say(Grade::Warning, format!("only root can look at {file}"), "sudo kermanich doctor");
                continue;
            }
            Err(e) => {
                say(Grade::Problem, format!("{}: {e}", path.display()), "look at the disk");
                continue;
            }
        };
        match kermanich_file::parse(file, &text) {
            Ok(docs) => {
                for l in docs.first().map(|d| known::unknown(file, d, names)).unwrap_or_default() {
                    let end = if l.ends_with('?') { "" } else { "." };
                    say(grade, format!("{l}{end} {then}"), restart(file));
                }
            }
            Err(e) => say(Grade::Problem, e.to_string(), restart(file)),
        }
    }
    out
}

/// People have to install another root after an upgrade. They hear it before, and until it is done.
fn roots(core: Option<Result<ClusterReply, Fault>>, before: bool) -> Option<(Grade, String, String)> {
    match core {
        Some(Err(f)) if f.code == "UpgradeNotFinished" => {
            let text = "each machine signs with a root of its own until the upgrade is finished";
            Some((Grade::Good, text.into(), "kermanich upgrade finish, and then kermanich authority".into()))
        }
        Some(Ok(ClusterReply::Authorities(all))) if all.iter().all(|a| !a.signs) => {
            let first = all.first()?.number;
            let text = "each machine still signs with a root of its own. One root for all machines waits for you";
            let next = format!(
                "install it wherever a root of a machine is now: kermanich authority root {first}. \
                 Then: kermanich authority use {first}"
            );
            Some((Grade::Warning, text.into(), next))
        }
        Some(Ok(_)) => None,
        None | Some(Err(_)) => before.then(|| {
            let text = "this machine signs with a root of its own. The next release has one root for all machines, \
                        and does not use it until you say so";
            let next = "after `kermanich upgrade finish` see `kermanich authority`. Now there is nothing to do";
            (Grade::Good, text.into(), next.into())
        }),
    }
}
/// No member of OpenBao leads, as far as this one knows: cut off, or too few of them are there. Both look the same from
/// here, so it says what can be seen and where to look next.
fn alone(silent: Option<&[std::net::Ipv4Addr]>) -> (String, String) {
    let what = "unlocked, but it sees no member that leads. No secret can be stored here, and one that it gives can be old";
    match silent {
        None => (what.into(), "sudo kermanich doctor says which members it cannot reach".into()),
        Some([]) => (
            format!("{what}. The others take connections at port 8201"),
            "kermanich doctor on the other members. If all is good there, open 8201/tcp to this one".into(),
        ),
        Some(l) => {
            let l: Vec<String> = l.iter().map(|a| a.to_string()).collect();
            (
                format!("{what}. No connection to port 8201 of {}", l.join(", ")),
                "start those machines, or open 8201/tcp between all members".into(),
            )
        }
    }
}

/// Whether somebody leads the store, and who is not heard.
fn members(all: &[MemberView]) -> (bool, String, &'static str) {
    if let Some(l) = all.iter().find(|m| m.leads) {
        return (true, format!("{} leads", l.name), "");
    }
    let heard = |m: &&MemberView| m.applied.is_some_and(|a| a.1 < 5_000);
    let votes = || all.iter().filter(|m| m.votes);
    let names = |l: Vec<&MemberView>| l.iter().map(|m| m.name.as_str()).collect::<Vec<_>>().join(", ");
    let text = format!(
        "none of them leads, so nothing can be changed. This one hears {} of {} that vote, itself included, and not {}",
        votes().filter(heard).count(),
        votes().count(),
        names(votes().filter(|m| !heard(m)).collect())
    );
    (
        false,
        text,
        "kermanich status says why. Start those machines. If they run: docs, operate, \"Members are lost\"",
    )
}

/// The report, and whether there is a problem.
pub async fn run(sockets: &Path, p: &Paint, as_json: bool) -> (String, bool) {
    let mut l: Vec<Finding> = Vec::new();
    let mut add = |grade, what: &str, text: String, next: &str| {
        l.push(Finding { grade, what: what.into(), text: clean(&text), next: next.into() })
    };
    use Grade::*;
    for u in kermanich_setup::units::all().into_iter().filter(units::Unit::is_wanted) {
        match kermanich_setup::is_active(u.name) {
            true => add(Good, u.name, "runs".into(), ""),
            false => add(Problem, u.name, "does not run".into(), &format!("journalctl -u {} -n 50", u.name)),
        }
    }
    for s in kermanich_setup::sockets() {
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
    // Whoever may not ask learns it from the others.
    let (path, ask) = (sockets.join("client.sock"), Request::Cluster(ClusterRequest::Members));
    let ask = wire::call::<_, Reply>(&path, &ask);
    if let Ok(Ok(Reply::Cluster(ClusterReply::Members(all)))) =
        tokio::time::timeout(Duration::from_secs(20), ask).await
    {
        let (good, text, next) = members(&all);
        add(if good { Good } else { Problem }, "members", text, next);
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
    if let Some(o) = kermanich_setup::upgrade::origin() {
        // No fault: whoever builds them has none to compare with.
        let version = kermanich_proto::version::shown();
        add(Good, "programs", if o.is_empty() { version } else { format!("{version}: {o}") }, "");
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
    let asked = tokio::time::timeout(limit, crate::cluster::cluster(ClusterRequest::Authorities)).await.ok();
    // A core of the release before does not know the question, and then the files say it.
    if let Some((grade, text, next)) = roots(asked, upgrade::has_root_of_before()) {
        add(grade, "certificates of pages", text, &next);
    }
    let bao = tokio::time::timeout(limit, Bao::new(kermanich_setup::SOCKET).health()).await;
    let path = sockets.join("courier.sock");
    let ask = wire::call::<_, secrets::Reply>(&path, &secrets::Request::Health);
    // It asks OpenBao several times.
    let courier = tokio::time::timeout(limit * 3, ask).await;
    let alone = matches!(&courier, Ok(Ok(secrets::Reply::Health(Err(f)))) if f.code == NO_LEADER)
        .then(|| alone(kermanich_setup::member::silent().as_deref()));
    match bao {
        Ok(Ok(Health::Active | Health::Standby)) if alone.is_some() => {
            let (text, next) = alone.clone().unwrap_or_default();
            add(Problem, "OpenBao", text, &next)
        }
        Ok(Ok(Health::Active)) => add(Good, "OpenBao", "unlocked".into(), ""),
        // With several members only one of them answers, and the others pass requests on to it.
        Ok(Ok(Health::Standby)) => add(Good, "OpenBao", "unlocked, and another member leads".into(), ""),
        Ok(Ok(h)) => add(Problem, "OpenBao", format!("{h:?}"), "journalctl -u openbao -n 50"),
        Ok(Err(e)) => add(Problem, "OpenBao", e.text, "systemctl status openbao, and look as root"),
        Err(_) => add(Problem, "OpenBao", "does not answer".into(), "look at the space for its audit files"),
    }
    match courier {
        _ if alone.is_some() => {
            add(Warning, "courier", "answers, and waits for a leader of OpenBao".into(), "")
        }
        Ok(Ok(secrets::Reply::Health(Ok(t)))) => add(Good, "courier", t, ""),
        Ok(Ok(secrets::Reply::Health(Err(f)))) | Ok(Err(f)) => add(Problem, "courier", f.text, &f.fix),
        _ => add(Problem, "courier", "does not answer".into(), "journalctl -u kermanich-courier -n 50"),
    }
    let aws = units::all().into_iter().filter(|u| u.needs == Some(units::ACCOUNTS));
    let aws: Vec<_> = aws.map(|u| (u.is_installed(), u.is_wanted())).collect();
    let connected = Path::new(units::ACCOUNTS).exists();
    match (connected, aws.iter().all(|u| u.0)) {
        (false, true) => add(Good, "AWS", "no account is connected".into(), ""),
        (false, false) => add(Good, "AWS", "these programs have no part for it".into(), ""),
        (true, false) => {
            let next = format!("install a release, or remove {}", units::ACCOUNTS);
            add(Problem, "AWS", "an account is connected, and its programs are missing".into(), &next)
        }
        (true, true) => {
            let path = sockets.join("broker.sock");
            let ask = wire::call::<_, BrokerReply>(&path, &BrokerRequest::Health);
            // It asks AWS for each account.
            match tokio::time::timeout(Duration::from_secs(20), ask).await {
                Ok(Ok(BrokerReply::Health(l))) if l.is_empty() => {
                    add(Warning, "AWS", format!("{} names no account", units::ACCOUNTS), "")
                }
                Ok(Ok(BrokerReply::Health(l))) => {
                    for (account, r) in l {
                        let what = format!("AWS account {account}");
                        match r {
                            Ok(_) => add(Good, &what, "gives us the role that reads".into(), ""),
                            Err(f) => add(Problem, &what, f.text, &f.fix),
                        }
                    }
                }
                Ok(Err(f)) if f.code == "Forbidden" => {
                    add(Warning, "AWS", "only root can ask the broker".into(), "sudo kermanich doctor")
                }
                Ok(Err(f)) => add(Problem, "AWS", f.text, "journalctl -u kermanich-broker-aws -n 50"),
                _ => add(
                    Problem,
                    "AWS",
                    "the broker does not answer".into(),
                    "journalctl -u kermanich-broker-aws -n 50",
                ),
            }
        }
    }
    let file = "/etc/kermanich/sources.yaml";
    match std::fs::read(file).map_err(|e| format!("{file}: {e}")).and_then(|t| read_sources(file, &t)) {
        Ok(s) if s.is_empty() => {
            add(Warning, "sources", "no repository is trusted".into(), "kermanich setup --source <address>")
        }
        Ok(s) => add(Good, "sources", format!("{} trusted repositories", s.len()), ""),
        Err(e) => add(Problem, "sources", e, "correct the file"),
    }
    for f in names(Path::new("/etc/kermanich")) {
        add(f.grade, &f.what, f.text, &f.next);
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

#[cfg(test)]
mod tests {
    use super::*;
    use kermanich_proto::cluster::AuthorityView;

    #[test]
    fn another_root_is_said_before_the_upgrade_and_until_it_is_done() {
        let one = |signs| AuthorityView { number: 1, root: String::new(), only: vec![], made: 0, signs };
        let says = |all| roots(Some(Ok(ClusterReply::Authorities(all))), false);
        let late = Fault::new("UpgradeNotFinished", "");
        let (grade, _, next) = roots(Some(Err(late)), false).unwrap();
        assert!(grade == Grade::Good && next.starts_with("kermanich upgrade finish"));
        let strange = Fault::new("BadRequest", "a core from before");
        assert!(
            roots(Some(Err(strange.clone())), false).is_none() && roots(Some(Err(strange)), true).is_some()
        );
        assert!(roots(None, false).is_none() && says(vec![]).is_none() && says(vec![one(true)]).is_none());
        let (grade, _, next) = roots(None, true).unwrap();
        assert!(grade == Grade::Good && next.contains("Now there is nothing to do"));
        let (grade, _, next) = says(vec![one(false)]).unwrap();
        assert!(grade == Grade::Warning && next.contains("kermanich authority use 1"));
    }
    #[test]
    fn an_openbao_without_a_leader_says_whom_it_cannot_reach() {
        let two = ["192.0.2.2".parse().unwrap(), "192.0.2.3".parse().unwrap()];
        let (text, next) = alone(Some(&two));
        assert!(text.contains("sees no member that leads") && text.contains("8201 of 192.0.2.2, 192.0.2.3"));
        assert!(next.contains("start those machines"));
        // They can be reached from here, so it is the way to this one.
        assert!(alone(Some(&[])).1.contains("open 8201/tcp to this one"));
        assert!(alone(None).1.starts_with("sudo kermanich doctor"));
    }
    #[test]
    fn a_store_without_a_leader_is_a_problem() {
        let one = |name: &str, leads, applied| MemberView {
            name: name.into(),
            id: 1,
            address: String::new(),
            leads,
            votes: true,
            applied,
            program: None,
            secrets: None,
        };
        let all =
            [one("m1", false, Some((9, 0))), one("m2", false, None), one("m3", false, Some((8, 60_000)))];
        let (good, text, _) = members(&all);
        assert!(!good && text.contains("hears 1 of 3 that vote") && text.ends_with("not m2, m3"), "{text}");
        assert!(members(&[one("m1", true, None)]).0);
    }
    #[test]
    fn a_wrong_name_in_a_setting_file_is_found() {
        let dir = std::env::temp_dir().join(format!("doctor-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(names(&dir).is_empty(), "every file may be missing");
        std::fs::write(dir.join("node.yaml"), "address: 192.0.2.11\nvolumeGruop: data\n").unwrap();
        std::fs::write(dir.join("audit.yaml"), "file_days: 4000\n").unwrap();
        std::fs::write(dir.join("ui.yaml"), "names: [console.example.com]\n").unwrap();
        let l = names(&dir);
        assert_eq!(l.len(), 2);
        assert!(l[0].grade == Grade::Warning && l[1].grade == Grade::Problem);
        assert_eq!(
            l[0].text,
            "node.yaml:2: `volumeGruop` is not known here. Did you mean `volumeGroup`? It does nothing"
        );
        assert!(l[0].next.ends_with("restart kermanich-node") && l[1].text.contains("`file-days`"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
