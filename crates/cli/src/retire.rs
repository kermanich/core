//! `kermanich member retire`: a fault says whether the member is out already, and what to do next.
//!
//! The order has two parts: the store counts without the member, and then OpenBao does. If the lead moves between them,
//! or the answer is lost, only the list of members can tell how far it came.
use crate::{clean, cluster::cluster};
use kermanich_proto::{
    Fault,
    cluster::{ClusterReply, ClusterRequest, MemberView},
};
use std::{net::SocketAddr, time::Duration};
use tokio::time::Instant;

/// How long somebody may need to lead again.
const PATIENCE: Duration = Duration::from_secs(15);

pub async fn retire(names: Vec<String>) -> Result<ClusterReply, Fault> {
    // Where they are, because afterwards the list does not say it any more.
    let before = match cluster(ClusterRequest::Members).await {
        Ok(ClusterReply::Members(l)) => l,
        _ => vec![],
    };
    let q = match <[String; 1]>::try_from(names.clone()) {
        Ok([name]) => ClusterRequest::RetireMember { name },
        Err(names) => ClusterRequest::RetireMembers { names },
    };
    let f = match cluster(q).await {
        Ok(r) => return Ok(r),
        Err(f) => f,
    };
    // Nothing has begun then.
    if matches!(f.code.as_str(), "BadRequest" | "Forbidden" | "OldCore") {
        return Err(f);
    }
    let end = Instant::now() + PATIENCE;
    let now = loop {
        if let Ok(ClusterReply::Members(l)) = cluster(ClusterRequest::Members).await
            && l.iter().any(|m| m.leads)
        {
            break Some(l);
        }
        if Instant::now() >= end {
            break None;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    };
    Err(explain(&names, &before, now.as_deref(), f))
}
/// The address of a machine. `None`: members on one machine, as in tests, have no OpenBao each.
fn address(m: &MemberView) -> Option<String> {
    let a = m.address.parse::<SocketAddr>().ok()?.ip();
    (!a.is_loopback()).then(|| a.to_string())
}
/// `now`: the members as the one that leads knows them. `None`: nobody leads.
fn explain(names: &[String], before: &[MemberView], now: Option<&[MemberView]>, f: Fault) -> Fault {
    let list = |l: &[&MemberView]| l.iter().map(|m| clean(&m.name)).collect::<Vec<_>>().join(", ");
    let is = |l: &[&MemberView]| if l.len() == 1 { "is" } else { "are" };
    let ours: Vec<&MemberView> = before.iter().filter(|m| names.contains(&m.name)).collect();
    let finish = |l: &[&MemberView]| {
        let a: Vec<String> = l.iter().filter_map(|m| address(m)).collect();
        if a.is_empty() { String::new() } else { format!("kermanich member retire {}", a.join(" ")) }
    };
    if ours.is_empty() {
        // It was out before, or never there, or an address was given: that is only about OpenBao.
        if f.code != "NotFound" || !f.fix.is_empty() {
            return f;
        }
        let text = format!("{}. If it was taken out before, only OpenBao may still count it", f.text);
        return Fault::new(&f.code, text)
            .fix("kermanich member list. To make sure of OpenBao: kermanich member retire <its address>");
    }
    let Some(now) = now else {
        let text = format!(
            "nobody leads now, so nobody knows whether {} {} out: {}",
            list(&ours),
            is(&ours),
            f.text
        );
        let names: Vec<_> = ours.iter().map(|m| clean(&m.name)).collect();
        let again = match finish(&ours) {
            a if a.is_empty() => String::new(),
            a => format!(" If not, for OpenBao: {a}"),
        };
        let fix = format!(
            "kermanich member list, until one leads. If it is still there: kermanich member retire {}.{again}",
            names.join(" ")
        );
        return Fault::new(&f.code, text).fix(fix);
    };
    let (still, out): (Vec<&MemberView>, Vec<&MemberView>) =
        ours.iter().copied().partition(|m| now.iter().any(|n| n.id == m.id));
    let mut text = vec![];
    if !out.is_empty() {
        text.push(format!("{} {} out of the store already", list(&out), is(&out)));
    }
    if !still.is_empty() {
        let (votes, rest): (Vec<_>, Vec<_>) =
            still.iter().copied().partition(|m| now.iter().any(|n| n.id == m.id && n.votes));
        if !votes.is_empty() {
            let what = if votes.len() == 1 { "a member" } else { "members" };
            text.push(format!("{} {} still {what}", list(&votes), is(&votes)));
        }
        if !rest.is_empty() {
            text.push(format!("{} {} still in the list, without a vote", list(&rest), is(&rest)));
        }
    }
    text.push(f.text.clone());
    let fix = match (still.is_empty(), f.fix.is_empty()) {
        // For OpenBao. Doing it twice does no harm.
        (true, _) => match finish(&out) {
            a if a.is_empty() => f.fix.clone(),
            a => a,
        },
        (false, false) => f.fix.clone(),
        // Its text says what to do first.
        (false, true) if f.code == "Refused" => String::new(),
        (false, true) => {
            let mut l: Vec<_> = still.iter().map(|m| clean(&m.name).to_string()).collect();
            // An address is only for OpenBao.
            l.extend(out.iter().filter_map(|m| address(m)));
            format!("kermanich member retire {}", l.join(" "))
        }
    };
    Fault::new(&f.code, text.join(". ")).fix(fix)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(names: &[(&str, bool)]) -> Vec<MemberView> {
        let one = |(i, (name, votes)): (usize, &(&str, bool))| MemberView {
            name: (*name).into(),
            id: name[1..].parse().unwrap(),
            address: format!("192.0.2.{}:14611", &name[1..]),
            leads: i == 0,
            votes: *votes,
            applied: None,
            program: None,
            secrets: None,
        };
        names.iter().enumerate().map(one).collect()
    }
    fn say(names: &[&str], now: Option<&[MemberView]>, f: Fault) -> (String, String) {
        let before = all(&[("m1", true), ("m2", true), ("m3", true), ("m4", false)]);
        let names: Vec<String> = names.iter().map(|n| (*n).to_owned()).collect();
        let f = explain(&names, &before, now, f);
        (f.text, f.fix)
    }
    #[test]
    fn a_fault_says_whether_the_member_is_out() {
        let cut = || Fault::new("Interrupted", "another member leads now");
        // The store is through, and OpenBao was never asked.
        let now = all(&[("m1", true), ("m2", true), ("m4", true)]);
        let (text, fix) = say(&["m3"], Some(&now), cut());
        assert_eq!(text, "m3 is out of the store already. another member leads now");
        assert_eq!(fix, "kermanich member retire 192.0.2.3");
        // Nothing has happened.
        let now = all(&[("m1", true), ("m2", true), ("m3", true), ("m4", false)]);
        let (text, fix) = say(&["m3"], Some(&now), cut());
        assert!(text.starts_with("m3 is still a member. "), "{text}");
        assert_eq!(fix, "kermanich member retire m3");
        // Cut off in the middle.
        let now = all(&[("m1", true), ("m2", true), ("m3", false), ("m4", true)]);
        let (text, fix) = say(&["m3"], Some(&now), cut());
        assert!(text.starts_with("m3 is still in the list, without a vote. "), "{text}");
        assert_eq!(fix, "kermanich member retire m3");
        // A refusal says itself what comes first.
        let no = Fault::new("Refused", "2 voting members would remain. Add another member first");
        let (text, fix) = say(&["m3"], Some(&all(&[("m1", true), ("m2", true), ("m3", true)])), no);
        assert!(text.starts_with("m3 is still a member. 2 voting") && fix.is_empty(), "{text} {fix}");
        // Nobody can tell.
        let (text, fix) = say(&["m3"], None, cut());
        assert!(text.starts_with("nobody leads now, so nobody knows whether m3 is out"), "{text}");
        assert!(fix.contains("member retire m3.") && fix.ends_with("member retire 192.0.2.3"), "{fix}");
        // Two, and one of them was out already with a new one of the same name in its place.
        let mut now = all(&[("m1", true), ("m2", true), ("m3", true)]);
        now[1].id = 9;
        let (text, fix) = say(&["m2", "m3"], Some(&now), cut());
        assert!(text.starts_with("m2 is out of the store already. m3 is still a member"), "{text}");
        assert_eq!(fix, "kermanich member retire m3 192.0.2.2");
        // The second time.
        let (text, fix) = say(&["m7"], Some(&now), Fault::new("NotFound", "there is no member m7"));
        assert!(text.contains("only OpenBao may still count it") && fix.contains("<its address>"), "{text}");
    }
}
