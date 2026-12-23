//! `kermanich node health`: what the machines say about their own parts.
use crate::{
    Out,
    cluster::cluster,
    show::{clean, table},
    unexpected, usage,
};
use kermanich_proto::{
    care::{Care, Measured, Power, PowerIs},
    cluster::{ClusterReply, ClusterRequest, Grade, HealthView},
};

pub async fn show(name: Option<String>, json: bool) -> Out {
    let ClusterReply::Health(mut all) = cluster(ClusterRequest::Health).await? else {
        return Err(unexpected());
    };
    if let Some(n) = &name {
        all.retain(|h| h.name == *n);
        if all.is_empty() {
            return Err(usage(format!("there is no node {n}")));
        }
    }
    if json {
        return Ok((format!("{:#}\n", serde_json::json!(all)), 0));
    }
    Ok((if name.is_some() { all.iter().map(one).collect() } else { list(&all) }, 0))
}
/// What stands in the column of one part.
fn word(h: &HealthView, part: &str) -> String {
    if h.care.as_ref().is_none_or(|c| c.hardware.is_none()) {
        return "unknown".into();
    }
    let of = |g: Grade| h.faults.iter().any(|f| f.grade == g && f.name.starts_with(part));
    match () {
        () if of(Grade::Serious) => "FAILS",
        () if of(Grade::Soon) => "repair soon",
        // Something can still be said of the rest, and nobody should read "well".
        () if of(Grade::Unknown) => "unknown",
        () => "well",
    }
    .into()
}
fn list(all: &[HealthView]) -> String {
    let mut rows = vec![["NAME", "MEMORY", "DISKS", "HEAT", "NETWORK"].map(str::to_owned).to_vec()];
    for h in all {
        let parts = ["memory", "disk-", "heat", "port-"].map(|p| word(h, p));
        rows.push([h.name.clone()].into_iter().chain(parts).collect());
    }
    let mut o = table(&rows);
    let mut said = false;
    for h in all {
        for f in h.faults.iter().filter(|f| f.grade != Grade::Unknown) {
            o += if said { "" } else { "\n" };
            said = true;
            o += &format!("{}: {}\n", h.name, clean(&f.text));
        }
    }
    if rows.iter().skip(1).any(|r| r.iter().any(|w| w == "unknown")) {
        o += "\nUnknown is not well. Why: kermanich node health <name>\n";
    }
    o
}
fn power(p: &Power) -> String {
    let is = match p.is {
        PowerIs::Unknown => "unknown",
        PowerIs::Mains => "mains",
        PowerIs::Battery => "ON BATTERY",
        PowerIs::Low => "ON BATTERY, NEARLY EMPTY",
    };
    let mut all = vec![format!("{is}, says {}", p.ups)];
    all.extend(p.charge.map(|c| format!("{c} % full")));
    all.extend(p.runtime.map(|r| format!("lasts {} minutes", r / 60)));
    all.extend(p.silent.as_ref().map(|s| format!("NOBODY KNOWS IT NOW: {s}")));
    all.extend(p.down.map(|_| "the machine goes down".into()));
    all.join(", ")
}
fn one(h: &HealthView) -> String {
    let mut o = format!("{}\n", h.name);
    let Some(Care { hardware: Some(w), .. }) = h.care.as_deref() else {
        return o + "  says nothing about itself: it is not connected, or its agent is older than this\n";
    };
    let mut line = |a: &str, b: String| o += &format!("  {a:<12} {}\n", clean(&b));
    match &w.memory {
        Measured::Missing(why) => line("memory", format!("unknown: {why}")),
        Measured::Known(m) => {
            let c = match &m.corrected {
                Measured::Known(c) if c.all == 0 => "no corrected errors".into(),
                Measured::Known(c) => format!("{} corrected errors, {} of them: {}", c.all, c.most, c.module),
                Measured::Missing(why) => format!("corrected errors unknown: {why}"),
            };
            line("memory", format!("{} errors that could not be corrected within 24 h, {c}", m.uncorrected));
            if m.lost > 0 {
                line("", format!("{} KiB are broken and no longer used", m.lost >> 10));
            }
            if m.checks > 0 {
                line("", format!("{} machine checks of an unknown kind: journalctl -k", m.checks));
            }
        }
    }
    for d in &w.disks {
        let what = match &d.state {
            Measured::Missing(why) => format!("unknown: {why}"),
            Measured::Known(s) => {
                let mut all = s.failing.clone();
                all.extend(s.worn.map(|w| format!("{w} % of its life used")));
                all.extend(s.spare.map(|(l, _)| format!("{l} % spare room left")));
                all.extend((s.bad > 0).then(|| format!("{} places wait to be replaced", s.bad)));
                all.extend((d.errors > 0).then(|| format!("{} new errors within 24 h", d.errors)));
                all.extend(s.celsius.map(|c| format!("{c} °C")));
                let first = if s.failing.is_empty() { "says that it is well" } else { "FAILS" };
                all.insert(0, first.into());
                all.join(", ")
            }
        };
        line(&d.name, format!("{} {}: {what}", d.model, d.serial).trim_start().to_owned());
    }
    match &w.heat {
        Measured::Missing(why) => line("heat", format!("unknown: {why}")),
        Measured::Known(t) => {
            let limit = t.limit.map_or("no known limit".into(), |l| format!("its limit is {} °C", l / 1000));
            line("heat", format!("{} °C at {}, {limit}", t.now / 1000, t.sensor));
            if t.slowed > 0 {
                line("", "processors were slowed down because of it within 10 minutes".into());
            }
        }
    }
    if let Some(p) = h.care.as_ref().and_then(|c| c.power.as_ref()) {
        line("power", power(p));
    }
    for p in &w.ports {
        let state = match (p.carrier, p.known) {
            (true, _) => "has a link",
            (_, true) => "HAS LOST ITS LINK",
            _ => "has no link, and never had one",
        };
        let bond = p.bond.as_ref().map(|b| format!(", part of {b}")).unwrap_or_default();
        line(&p.name, format!("{state}{bond}"));
    }
    o
}
