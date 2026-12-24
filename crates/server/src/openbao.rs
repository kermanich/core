//! The OpenBao of each member, as the cores tell each other.
//!
//! A member counts for the secrets when it has a vote in OpenBao and has caught up there. OpenBao gives a vote to one
//! that has joined after 10 s without a fault, less than 10 s since its last contact and at most 1000 records behind
//! (`defaultAutopilotConfig`, `internal/physical/raft/raft_autopilot.go`, openbao v2.7.4). A thousand records can be
//! many secrets, so the last record is compared here as well. `autopilot/state` would say all that, but the courier has
//! no right to it in installations that exist, and only a root token could give it one.
use kermanich_control::courier::{Courier, Socket};
use kermanich_proto::{
    cluster::{Beside, SecretsOf},
    secrets::{Reply, Request},
};
use kermanich_store::{DiskStore, MemberState};
use std::{collections::VecDeque, net::SocketAddr, path::PathBuf, time::Duration};

const EVERY: Duration = Duration::from_secs(2);
/// So many looks ago is "before".
const LOOKS: usize = 3;

/// Asks the courier of this machine and tells the others, for ever.
pub async fn keep_telling(store: DiskStore, courier: PathBuf) {
    let courier = Socket(courier);
    let mut seen: VecDeque<u64> = VecDeque::new();
    loop {
        let asked = tokio::time::timeout(Duration::from_secs(4), courier.ask(Request::Standing)).await;
        let now = match asked {
            Ok(Ok(Reply::Standing(s))) => Some(s),
            _ => None,
        };
        match &now {
            Some(s) => seen.push_back(s.applied),
            None => seen.clear(),
        }
        if seen.len() > LOOKS {
            seen.pop_front();
        }
        let before = (seen.len() == LOOKS).then(|| seen[0]);
        store.tell_beside(Beside { now, before });
        tokio::time::sleep(EVERY).await;
    }
}
/// `None` for members on one machine, as in tests: they have no OpenBao each.
pub fn secrets_of(m: &MemberState, all: &[MemberState]) -> Option<SecretsOf> {
    let at = m.place.address.parse::<SocketAddr>().ok()?.ip();
    if at.is_loopback() {
        return None;
    }
    Some(judge(&at.to_string(), m.beside.as_ref(), all.iter().filter_map(|m| m.beside.as_ref())))
}
fn judge<'a>(at: &str, own: Option<&Beside>, all: impl Iterator<Item = &'a Beside>) -> SecretsOf {
    let Some(own) = own else { return SecretsOf::Unknown };
    let Some(now) = &own.now else { return SecretsOf::Silent };
    // One that was cut off calls itself active for a moment longer, and has less.
    let active = all
        .filter(|b| b.now.as_ref().is_some_and(|n| n.active))
        .max_by_key(|b| b.now.as_ref().map(|n| n.applied));
    let Some((lead, before)) = active.and_then(|b| Some((b.now.as_ref()?, b.before))) else {
        return SecretsOf::NoLeader;
    };
    if !lead.votes.iter().any(|v| v == at) {
        return SecretsOf::NoVote;
    }
    // Before anything new is written, one that is cut off has as much as the others. The next secret passes it by.
    if !now.led {
        return SecretsOf::CutOff;
    }
    // Both were asked at different moments, so the newest records may be missing only in what we heard.
    match before.unwrap_or(lead.applied).saturating_sub(now.applied) {
        0 => SecretsOf::Whole,
        n => SecretsOf::Behind(n),
    }
}
/// The addresses of the members whose OpenBao takes connections from the others.
pub async fn answers(all: &[MemberState]) -> Vec<String> {
    let mut asked = tokio::task::JoinSet::new();
    for a in all.iter().filter_map(|m| m.place.address.parse::<SocketAddr>().ok()) {
        asked.spawn(async move {
            let to = SocketAddr::new(a.ip(), 8201);
            let up = tokio::time::timeout(Duration::from_secs(2), tokio::net::TcpStream::connect(to)).await;
            matches!(up, Ok(Ok(_))).then(|| a.ip().to_string())
        });
    }
    asked.join_all().await.into_iter().flatten().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use kermanich_proto::secrets::Standing;
    #[test]
    fn a_member_counts_when_it_has_a_vote_and_everything() {
        let says = |active, applied, before, votes: &[&str]| Beside {
            now: Some(Standing {
                active,
                applied,
                votes: votes.iter().map(|v| v.to_string()).collect(),
                led: true,
            }),
            before,
        };
        let lead = says(true, 90, Some(85), &["1", "2"]);
        let is = |at: &str, own: &Beside, lead: &Beside| judge(at, Some(own), [own, lead].into_iter());
        assert_eq!(is("1", &lead, &lead), SecretsOf::Whole);
        assert_eq!(is("2", &says(false, 85, None, &[]), &lead), SecretsOf::Whole);
        assert_eq!(is("2", &says(false, 80, None, &[]), &lead), SecretsOf::Behind(5));
        assert_eq!(is("3", &says(false, 90, None, &[]), &lead), SecretsOf::NoVote);
        let mut off = says(false, 85, None, &[]);
        off.now.as_mut().unwrap().led = false;
        assert_eq!(is("2", &off, &lead), SecretsOf::CutOff);
        // The one that leads has just begun: only its newest record is known.
        assert_eq!(is("2", &says(false, 85, None, &[]), &says(true, 90, None, &["2"])), SecretsOf::Behind(5));
        // An old one that was cut off and still calls itself active.
        let old = says(true, 70, Some(70), &["1", "2", "3"]);
        assert_eq!(judge("3", Some(&old), [&old, &lead].into_iter()), SecretsOf::NoVote);
        // Nothing heard is never the same as all is well.
        assert_eq!(judge("1", None, [&lead].into_iter()), SecretsOf::Unknown);
        let silent = Beside::default();
        assert_eq!(is("1", &silent, &lead), SecretsOf::Silent);
        assert_eq!(judge("2", Some(&says(false, 85, None, &[])), [&silent].into_iter()), SecretsOf::NoLeader);
    }
}
