//! `Entry` with the class `aws`: a network load balancer in front of the proxies on our own machines. It
//! passes connections on and opens none of them, so routes, certificates and limits stay with our proxy.
//!
//! The proxy sees the address of the caller itself, because the balancer keeps it
//! (`preserve_client_ip.enabled`). The other way is a header, proxy protocol v2. Then a proxy has to believe
//! whoever reaches its port, and has to know which callers send the header. Keeping the address needs
//! machines in the same network, and a machine cannot reach itself through the balancer.
use super::{child, have, link, not_ready, part, retire};
use crate::{
    builtin::{Context, next, one_role, retiring, set, wait},
    db::NodeRow,
    nodes::{self, NodeState},
};
use kermanich_model::{Id, Object, Value};
use kermanich_proto::engine::{Child, Next, Step, Subject};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    net::{IpAddr, Ipv4Addr},
};

pub const BALANCER: &str = "AWS::ElasticLoadBalancingV2::LoadBalancer";
pub const TARGETS: &str = "AWS::ElasticLoadBalancingV2::TargetGroup";
pub const LISTENER: &str = "AWS::ElasticLoadBalancingV2::Listener";
pub const GROUP: &str = "AWS::EC2::SecurityGroup";
pub const RULE: &str = "AWS::EC2::SecurityGroupIngress";
/// Name of the part, port outside, field with the port on the machines, its default.
const PORTS: [(&str, i64, &str, i64); 2] = [("http", 80, "httpPort", 80), ("https", 443, "httpsPort", 443)];

/// A machine as the store knows it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Place {
    pub node: Id,
    pub name: String,
    /// Its own address in the network of the cloud. `Err`: why it is not known, or of no use.
    pub address: Result<Ipv4Addr, String>,
    /// Why it gets no callers.
    pub out: Option<String>,
    /// It answered a moment ago.
    pub well: bool,
}
pub fn look(c: &Context) -> Vec<Place> {
    let (v, now) = (c.db.view(), c.db.world.now());
    let place = |m: nodes::MachineRow| {
        let out = match (&m.blocked, &m.closed) {
            (Some(why), _) => Some(why.clone()),
            _ if m.draining(now) => Some("is drained".into()),
            _ if m.locked.is_some() => Some("cannot open its keys, and so no certificate".into()),
            (_, Some(_)) => Some("is closed for programs".into()),
            // Silent and unreachable ones may work all the same. The balancer sees for itself.
            _ if m.state == NodeState::Lost => Some(format!("is {}", m.word())),
            _ => None,
        };
        let address = match v.row::<NodeRow>(m.node.as_str()).and_then(|n| n.hello.endpoint).map(|a| a.ip()) {
            None => Err("has not said its address".to_owned()),
            Some(IpAddr::V4(a)) if a.is_private() => Ok(a),
            Some(a) => Err(format!("has the address {a}, which is not inside a network of AWS")),
        };
        Place { well: m.state == NodeState::Ready, node: m.node, name: m.name, address, out }
    };
    nodes::machines(&v).into_iter().map(place).collect()
}

pub fn check(o: &Object) -> Vec<(String, String)> {
    let mut bad = vec![];
    let list = |k: &str| o.spec.get(k).and_then(Value::as_list).unwrap_or_default();
    let subnets: BTreeSet<String> = list("aws.subnets").iter().map(Value::digest).collect();
    if o.spec.get("aws").is_some() && subnets.len() < 2 {
        let text = "needs two subnets in different zones, so that callers get in while a zone fails";
        bad.push(("spec.aws.subnets".into(), text.into()));
    }
    let range = |t: &str| {
        let (a, n) = t.split_once('/')?;
        let (a, n) = (a.parse::<Ipv4Addr>().ok()?, n.parse::<u32>().ok().filter(|n| *n <= 32)?);
        (u32::from(a).checked_shl(n).unwrap_or(0) == 0).then_some(())
    };
    let callers = list("aws.callers");
    for (i, c) in callers.iter().enumerate() {
        if c.as_text().and_then(range).is_none() {
            let text = "is no range of IPv4 addresses such as 192.0.2.0/24";
            bad.push((format!("spec.aws.callers.{i}"), text.into()));
        }
    }
    let machines = list("aws.machines");
    if machines.iter().map(Value::digest).collect::<BTreeSet<_>>().len() < machines.len() {
        bad.push(("spec.aws.machines".into(), "names a group twice".into()));
    }
    if o.spec.get("aws.callers").is_some() && callers.is_empty() {
        bad.push(("spec.aws.callers".into(), "lets nobody in. Write 0.0.0.0/0 for everybody".into()));
    }
    bad
}

/// Addresses that get callers, by node. It is remembered, so that a gap in what we know takes nobody out.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Memory {
    serve: BTreeMap<Id, Ipv4Addr>,
}
/// What to do, and what a person should know.
struct Choice {
    serve: BTreeMap<Id, Ipv4Addr>,
    warning: Option<&'static str>,
}
fn choose(before: &BTreeMap<Id, Ipv4Addr>, all: &[Place]) -> Choice {
    let mut serve = BTreeMap::new();
    for p in all.iter().filter(|p| p.out.is_none()) {
        // An agent that does not say its address right now may still serve there.
        if let Some(a) = p.address.as_ref().ok().or_else(|| before.get(&p.node)) {
            serve.insert(p.node.clone(), *a);
        }
    }
    // If nobody answers us, the fault may be ours. The balancer asks the machines itself, and with an
    // empty list it could only refuse everybody.
    let well = |p: &Place| p.well && serve.contains_key(&p.node);
    if !before.is_empty() && !all.iter().any(well) {
        let mut serve = serve;
        for (n, a) in before {
            serve.entry(n.clone()).or_insert(*a);
        }
        let warning = "no machine is known to serve callers, so the balancer keeps the ones it had";
        return Choice { serve, warning: Some(warning) };
    }
    let warning = (serve.len() == 1).then_some("only one machine serves callers");
    Choice { serve, warning }
}

/// The whole of it, in an order in which it can be made.
pub fn parts(o: &Object, serve: &[Ipv4Addr]) -> Vec<Child> {
    let (name, spec) = (o.name.as_str(), &o.spec);
    let get = |k: &str| spec.get(k).cloned().unwrap_or(Value::Null);
    let pairs = |all: &[(&str, &str)]| {
        Value::List(
            all.iter()
                .map(|(k, v)| Value::map([("Key", Value::text(*k)), ("Value", Value::text(*v))]))
                .collect(),
        )
    };
    let callers = format!("{name}-callers");
    let ranges = spec.get("aws.callers").and_then(Value::as_list).unwrap_or_default();
    let rules = PORTS.iter().flat_map(|(_, port, ..)| {
        ranges.iter().map(|r| {
            Value::map([
                ("IpProtocol", "tcp".into()),
                ("FromPort", (*port).into()),
                ("ToPort", (*port).into()),
                ("CidrIp", r.clone()),
            ])
        })
    });
    // Without a group from the start it can never get one, and then everybody may connect.
    let group = Value::map([
        ("GroupDescription", Value::text(format!("who may connect to {}", o.label()))),
        ("VpcId", get("aws.vpc")),
        ("SecurityGroupIngress", Value::List(rules.collect())),
    ]);
    let internal = spec.get("aws.internal").and_then(Value::as_bool).unwrap_or(false);
    let balancer = Value::map([
        ("Type", "network".into()),
        ("Scheme", if internal { "internal" } else { "internet-facing" }.into()),
        ("Subnets", get("aws.subnets")),
        ("SecurityGroups", Value::List(vec![link(GROUP, &callers, "")])),
        // Two machines in two of three zones are enough for callers in all three.
        ("LoadBalancerAttributes", pairs(&[("load_balancing.cross_zone.enabled", "true")])),
    ]);
    let mut out = vec![part(GROUP, &callers, group), part(BALANCER, name, balancer)];
    let port = |field: &str, usual: i64| spec.get(field).and_then(Value::as_int).unwrap_or(usual);
    let ports: BTreeSet<i64> = PORTS.iter().map(|(_, _, field, usual)| port(field, *usual)).collect();
    for machines in spec.get("aws.machines").and_then(Value::as_list).into_iter().flatten() {
        // A rule can never be changed, so another port or group is another rule. The caller's address is kept, and the
        // group of the balancer counts all the same (user guide of network load balancers, "Security groups").
        let hash = &machines.digest()[..8];
        out.extend(ports.iter().map(|p| {
            let rule = Value::map([
                ("GroupId", machines.clone()),
                ("SourceSecurityGroupId", link(GROUP, &callers, "")),
                ("IpProtocol", "tcp".into()),
                ("FromPort", (*p).into()),
                ("ToPort", (*p).into()),
                ("Description", Value::text(format!("callers of {}", o.label()))),
            ]);
            part(RULE, format!("{name}-in-{hash}-{p}"), rule)
        }));
    }
    for (short, outside, field, usual) in PORTS {
        let port = port(field, usual);
        let serve: BTreeSet<&Ipv4Addr> = serve.iter().collect();
        let target = |a: &Ipv4Addr| Value::map([("Id", Value::text(a.to_string())), ("Port", port.into())]);
        let part_name = format!("{name}-{short}");
        let targets = Value::map([
            ("TargetType", "ip".into()),
            ("Protocol", "TCP".into()),
            // Only what a target without a port of its own would get. It can never change, theirs can.
            ("Port", outside.into()),
            ("VpcId", get("aws.vpc")),
            ("HealthCheckProtocol", "TCP".into()),
            ("HealthCheckIntervalSeconds", 10.into()),
            ("HealthyThresholdCount", 2.into()),
            ("UnhealthyThresholdCount", 2.into()),
            ("TargetGroupAttributes", pairs(&[("preserve_client_ip.enabled", "true")])),
            ("Targets", Value::List(serve.into_iter().map(target).collect())),
        ]);
        let forward =
            Value::map([("Type", "forward".into()), ("TargetGroupArn", link(TARGETS, &part_name, ""))]);
        let listener = Value::map([
            ("LoadBalancerArn", link(BALANCER, name, "")),
            ("Port", outside.into()),
            ("Protocol", "TCP".into()),
            ("DefaultActions", Value::List(vec![forward])),
        ]);
        out.push(part(TARGETS, &part_name, targets));
        out.push(part(LISTENER, &part_name, listener));
    }
    out
}

/// A balancer without a listener refuses every caller, and its address and the machines behind it look as always.
fn silent(s: &Subject) -> Option<String> {
    let real = |kind: &str, part: &str| child(s, kind, part)?.status.get("identifier").cloned();
    real(BALANCER, &s.object.name)?;
    let gone =
        PORTS.iter().filter(|(short, ..)| real(LISTENER, &format!("{}-{short}", s.object.name)).is_none());
    let gone: Vec<String> = gone.map(|(_, outside, ..)| outside.to_string()).collect();
    match gone.len() {
        0 => None,
        n if n == PORTS.len() => Some("the balancer has no listener, so it passes nothing on".into()),
        _ => {
            Some(format!("the balancer has no listener for port {}, so it passes nothing on there", gone[0]))
        }
    }
}

pub fn decide(s: &Subject, all: &[Place]) -> Next {
    let silent = silent(s);
    if retiring(s) {
        let mut n = next(s, retire(s));
        set(&mut n.status, "warning", silent.map_or(Value::Null, Value::text));
        return n;
    }
    let o = &s.object;
    let before: Memory = o.engine_state.parse().unwrap_or_default();
    let choice = choose(&before.serve, all);
    let name = |n: &Id| all.iter().find(|p| p.node == *n).map_or(n.as_str(), |p| p.name.as_str()).to_owned();
    let serve: Vec<Ipv4Addr> = choice.serve.values().copied().collect();
    let left = all.iter().filter(|p| !choice.serve.contains_key(&p.node));
    let left = left.filter_map(|p| Some((p.name.clone(), p.out.clone().or(p.address.clone().err())?)));
    let left: BTreeMap<String, Value> = left.map(|(n, why)| (n, Value::text(why))).collect();

    let want = parts(o, &serve);
    let step = if serve.is_empty() {
        let why: Vec<String> =
            left.iter().map(|(n, w)| format!("{n} {}", w.as_text().unwrap_or_default())).collect();
        wait(15, format!("no machine can serve callers yet. {}", why.join("; ")).trim_end().to_owned())
    } else if !have(s, &want) {
        Step::Children(want)
    } else {
        not_ready(s).unwrap_or(Step::Settled { recheck_seconds: 60 })
    };
    let mut n = next(s, step);
    if !serve.is_empty() {
        n.engine_state = Value::from_typed(&Memory { serve: choice.serve.clone() }).expect("plain data");
    }
    let real = |kind: &str, part: &str, k: &str| child(s, kind, part)?.status.get(k).cloned();
    let mut keys = BTreeMap::new();
    for (k, x) in [
        ("address", real(BALANCER, &o.name, "DNSName")),
        ("zone", real(BALANCER, &o.name, "CanonicalHostedZoneID")),
    ] {
        if let Some(x) = x {
            set(&mut n.status, k, x.clone());
            keys.insert(k.to_owned(), x);
        }
    }
    if let Some(x) = real(GROUP, &format!("{}-callers", o.name), "identifier") {
        // The machines have to let this group in. `aws.machines` does it, or whoever owns their groups.
        set(&mut n.status, "securityGroup", x);
    }
    set(&mut n.status, "machines", Value::List(choice.serve.keys().map(|n| Value::text(name(n))).collect()));
    set(&mut n.status, "left", Value::Map(left));
    let warning = silent.or(choice.warning.map(Into::into));
    set(&mut n.status, "warning", warning.map_or(Value::Null, Value::text));
    if keys.len() == 2 {
        n.connection = Some(one_role(keys));
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;

    fn place(n: u8, out: Option<&str>, well: bool) -> Place {
        Place {
            node: Id::parse(&format!("0000000000000000000000000{n}")).unwrap(),
            name: format!("m{n}"),
            address: Ok(Ipv4Addr::new(10, 0, 0, n)),
            out: out.map(Into::into),
            well,
        }
    }
    fn ends(c: &Choice) -> Vec<u8> {
        c.serve.values().map(|a| a.octets()[3]).collect()
    }

    #[test]
    fn machines_come_and_go() {
        let all = [place(1, None, true), place(2, None, true), place(3, Some("is drained"), true)];
        let c = choose(&BTreeMap::new(), &all);
        assert_eq!((ends(&c), c.warning), (vec![1, 2], None));
        // One is lost and another says so of itself: it goes.
        let c = choose(&c.serve, &[place(1, None, true), place(2, Some("is lost"), false)]);
        assert_eq!(ends(&c), [1]);
        assert!(c.warning.is_some());
    }
    #[test]
    fn what_we_do_not_know_takes_nobody_out() {
        let two = choose(&BTreeMap::new(), &[place(1, None, true), place(2, None, true)]).serve;
        // Nobody answers, or the rows are gone.
        let lost = [place(1, Some("is lost"), false), place(2, Some("is lost"), false)];
        for all in [&lost[..], &[]] {
            let c = choose(&two, all);
            assert_eq!(ends(&c), [1, 2]);
            assert!(c.warning.is_some());
        }
        // An address that is missing for now, and one that changed.
        let mut second = place(2, None, true);
        second.address = Err("has not said its address".into());
        assert_eq!(ends(&choose(&two, &[place(1, None, true), second.clone()])), [1, 2]);
        second.address = Ok(Ipv4Addr::new(10, 0, 0, 9));
        assert_eq!(ends(&choose(&two, &[place(1, None, true), second])), [1, 9]);
        // Nobody ever: that is no list.
        assert!(choose(&BTreeMap::new(), &lost).serve.is_empty());
    }
}
