//! A good backup before the first machine is changed. `kermanich upgrade back` brings programs back, and never what was
//! in the store before.
use super::order::{All, Goal, leader, part_of};
use super::{Site, stop, tell};
use crate::{cluster::cluster, usage};
use kermanich_proto::{Fault, cluster::ClusterRequest};
use kermanich_setup::{
    backup::{Ready, before_upgrade},
    upgrade::Part,
};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

/// What an upgrade needs before its first step.
#[derive(Clone, Debug, PartialEq)]
pub enum Care {
    /// One that is good and young, or a new one.
    Backup,
    /// An installation for tests goes on without.
    Tests,
    /// It has begun already. What is made now holds what the new release has written.
    Begun,
    /// A person goes past it, and says why.
    Without(String),
}
const NONE: &str = "an upgrade does not begin without a good backup";
pub const WAYS: &str = "kermanich backup setup --to … on every member that has none. To go past it: \
                        --without-backup \"<reason>\", which goes into the audit log";

impl Care {
    pub fn of(goal: &Goal, all: &All, without: Option<&str>) -> Result<Care, Fault> {
        if without.is_some_and(|w| w.trim().is_empty()) {
            return Err(usage("--without-backup \"<reason>\": say why"));
        }
        let members = || all.values().flatten().map(|s| &s.machine).filter(|m| m.member);
        let new = |m: &kermanich_setup::upgrade::Machine| {
            let to = goal.brings(&m.cpu).map(|t| t.id());
            to.is_some() && part_of(m, Part::Services).map(|i| i.id.clone()) == to
        };
        // The same OpenBao everywhere can also be that of the release before.
        let bao = |is: bool| members().any(|m| m.openbao.as_ref().is_some_and(|o| o.0 == is));
        Ok(match without {
            _ if members().any(new) || bao(true) && bao(false) => Care::Begun,
            Some(why) => Care::Without(why.trim().into()),
            None if members().next().is_some() && members().all(|m| m.test) => Care::Tests,
            None => Care::Backup,
        })
    }
    /// The line in the plan. `is`: what the members say now.
    pub fn line(&self, is: Option<&Result<Ready, Fault>>) -> String {
        let named = |name: &str, time: u64| {
            let t = jiff::Timestamp::from_millisecond(time as i64).unwrap_or(jiff::Timestamp::UNIX_EPOCH);
            format!("{name}, from {}", t.strftime("%Y-%m-%d %H:%M UTC"))
        };
        match (self, is) {
            (Care::Tests, _) => "No backup is looked for, because this is an installation for tests.".into(),
            (Care::Without(why), _) => {
                format!("WITHOUT A GOOD BACKUP, and the audit log will say why: {why}")
            }
            (_, Some(Ok(Ready::Good { name, time } | Ready::Made { name, time }))) => {
                format!("The last good backup: {}.", named(name, *time))
            }
            (Care::Begun, Some(Ok(Ready::Needed(why)))) => {
                format!("It has begun already, so no backup is made now: {why}.")
            }
            (Care::Begun, _) => {
                "It has begun already, so no backup is made now, and nobody names a good one.".into()
            }
            (Care::Backup, Some(Ok(Ready::Needed(why)))) => {
                format!("Before the first step a backup is made, because {why}.")
            }
            (Care::Backup, Some(Err(f))) => format!("IT WOULD STOP: {NONE}, and {}.\n{WAYS}", f.text),
            (Care::Backup, _) => "Before the first step it looks for a good backup.".into(),
        }
    }
    pub fn looks(&self) -> bool {
        matches!(self, Care::Backup | Care::Begun)
    }
}
/// Why the upgrade that goes on here began without one, if the audit log does not have it yet.
pub fn kept(all: &All) -> Option<String> {
    all.values().flatten().find_map(|s| s.machine.awaits.as_ref()?.without_backup.clone())
}
pub fn no_backup(f: &Fault) -> Fault {
    stop(format!("{NONE}, and nothing was changed: {}", f.text)).fix(match f.fix.as_str() {
        "" => WAYS.into(),
        x => format!("{x}, then the same command again. {WAYS}"),
    })
}

/// Asks the members for a good backup. `make`: has one made if there is none.
pub async fn look(site: &Arc<Site>, all: &All, make: bool, since: Instant) -> Result<Ready, Fault> {
    let members = all.iter().filter(|(_, s)| s.as_ref().is_ok_and(|s| s.machine.member));
    let members: Vec<String> = members.map(|(n, _)| n.clone()).collect();
    let leads = async || {
        for _ in 0..3 {
            match leader(&site.look().await) {
                Some(l) if site.hosts.contains_key(&l) => return Ok(l),
                Some(l) if make => {
                    tell(since, format!("{l} leads and is left out, so it hands the lead over"));
                    cluster(ClusterRequest::HandOver).await?;
                }
                Some(l) => return Err(stop(format!("{l} leads, and it is left out"))),
                None => {}
            }
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
        Err(stop("no member that takes part leads the core").fix("kermanich member list"))
    };
    let ask = async |m: &str, make: bool| {
        if make {
            tell(since, format!("{m}: makes a backup"));
        }
        let args = if make { "backup ready --make" } else { "backup ready" };
        let t = site.tool(m, args, if make { 3600 } else { 120 }).await;
        let t = t.map_err(|e| stop(format!("{m}: {e}")))?;
        serde_json::from_str::<Ready>(t.trim()).map_err(|e| stop(format!("{m}: {e}: {t}")))
    };
    before_upgrade(&members, make, leads, ask).await
}

/// A reason goes through a shell on the other side.
pub fn hex(t: &str) -> String {
    t.bytes().map(|b| format!("{b:02x}")).collect()
}
pub fn unhex(t: &str) -> Option<String> {
    let pairs = t.as_bytes().chunks(2);
    let l = pairs.map(|p| u8::from_str_radix(std::str::from_utf8(p).ok().filter(|p| p.len() == 2)?, 16).ok());
    String::from_utf8(l.collect::<Option<Vec<u8>>>()?).ok().filter(|t| !t.trim().is_empty())
}
