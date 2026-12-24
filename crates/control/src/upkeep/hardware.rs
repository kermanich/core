//! What the facts about the hardware of one machine mean. Only looks.
//!
//! The limits: 50 corrected errors within 24 hours are those of rasdaemon `2ef0f09d83a7`, `misc/rasdaemon.env`, there
//! for one page and here for one module. The rest is what the part says itself.
use super::Settings;
use kermanich_proto::{
    care::{Care, Disk, Measured},
    cluster::Grade,
};

const MINUTE: u64 = 60_000;
const CORRECTED: u64 = 50;
const WORN: u32 = 90;
/// Facts that are older say nothing. A disk is asked every 30 minutes, and one that sleeps not at all.
const OLD: u64 = 10 * MINUTE;

#[derive(Clone, Debug, PartialEq)]
pub struct Trouble {
    /// `disk-sda/failing`: the part, and what is wrong with it.
    pub name: String,
    pub grade: Grade,
    /// Only names, numbers and our own words, because it goes out in messages.
    pub text: String,
    pub next: &'static str,
    /// So long nobody is told.
    pub after: u64,
}
impl Trouble {
    /// Nobody can say whether there is the trouble `name`: `disk-sda/unknown` is about all of that part, and
    /// `memory/corrected-unknown` about one kind.
    pub fn hides(&self, name: &str) -> bool {
        let one = self.name.strip_suffix("-unknown").is_some_and(|n| n == name);
        let part =
            |n: &str| self.name.strip_suffix("/unknown").is_some_and(|p| n.split('/').next() == Some(p));
        self.grade == Grade::Unknown && (one || part(name))
    }
    pub fn closes(&self, s: &Settings) -> bool {
        let kind = self.name.split(['-', '/']).next().unwrap_or_default();
        self.grade == Grade::Serious && s.close.contains(kind)
    }
    /// Only for what the owner has declared.
    pub fn drains(&self, s: &Settings, care: &Care) -> bool {
        let Some(h) = &care.hardware else { return false };
        let is = |end: &str| self.name.starts_with("disk-") && self.name.ends_with(end);
        match self.name.as_str() {
            "memory/corrected" => s.drain_corrected.is_some_and(|most| {
                let c = h.memory.known().and_then(|m| m.corrected.known());
                c.is_some_and(|c| c.most >= most)
            }),
            _ => match s.drain_disk.as_deref() {
                Some("failing") => is("/failing"),
                Some("worn") => is("/failing") || is("/worn"),
                _ => false,
            },
        }
    }
}
/// Names of parts come from their makers.
fn plain(t: &str) -> String {
    t.chars().filter(|c| c.is_ascii_alphanumeric() || " -_./#:".contains(*c)).take(40).collect()
}

/// Everything that is wrong, and everything of which nobody can say whether it is. `clock` is that of the machine.
pub fn troubles(care: &Care, clock: u64) -> Vec<Trouble> {
    let mut out = vec![];
    let mut say = |name: String, grade, text: String, next, after| {
        out.push(Trouble { name, grade, text, next, after });
    };
    let Some(h) = &care.hardware else {
        return out;
    };
    let old = |at: u64, most: u64| clock.saturating_sub(at) > most;
    if old(h.at, OLD) {
        // Every part, so that nothing that was wrong counts as repaired.
        let disks = h.disks.iter().map(|d| format!("disk-{}", plain(&d.name)));
        let ports = h.ports.iter().map(|p| format!("port-{}", plain(&p.name)));
        for part in ["memory", "heat"].map(String::from).into_iter().chain(disks).chain(ports) {
            let text = "the agent has not looked for a while".to_owned();
            say(format!("{part}/unknown"), Grade::Unknown, text, "", 0);
        }
        return out;
    }

    const MODULE: &str =
        "kermanich node health. Move its programs away, and replace the module or the machine";
    match &h.memory {
        Measured::Missing(why) => say("memory/unknown".into(), Grade::Unknown, why.clone(), "", 0),
        Measured::Known(m) => {
            if m.uncorrected > 0 {
                let text = "memory or a processor had an error that could not be corrected";
                say("memory/uncorrected".into(), Grade::Serious, text.into(), MODULE, 0);
            }
            match &m.corrected {
                Measured::Known(c) if c.most >= CORRECTED => {
                    let text = format!(
                        "memory ({}) had {} errors within a day, all corrected",
                        plain(&c.module),
                        c.most
                    );
                    say("memory/corrected".into(), Grade::Soon, text, MODULE, 0);
                }
                Measured::Known(_) => {}
                Measured::Missing(why) => {
                    say("memory/corrected-unknown".into(), Grade::Unknown, why.clone(), "", 0);
                }
            }
        }
    }
    for d in &h.disks {
        disk(d, clock, &mut say);
    }
    match &h.heat {
        Measured::Missing(why) => say("heat/unknown".into(), Grade::Unknown, why.clone(), "", 0),
        Measured::Known(t) => {
            const AIR: &str = "look at fans, dust and the air around it";
            match t.limit {
                Some(l) if t.now >= l => {
                    let text =
                        format!("{} °C at {}, and its limit is {}", t.now / 1000, plain(&t.sensor), l / 1000);
                    say("heat/limit".into(), Grade::Serious, text, AIR, 2 * MINUTE);
                }
                Some(_) => {}
                None => {
                    let text = "no sensor names a limit".to_owned();
                    say("heat/limit-unknown".into(), Grade::Unknown, text, "", 0);
                }
            }
            if t.slowed > 0 {
                let text = "processors are slowed down because of heat".to_owned();
                say("heat/slowed".into(), Grade::Soon, text, AIR, 10 * MINUTE);
            }
        }
    }
    for p in h.ports.iter().filter(|p| p.known && !p.carrier) {
        let of = p.bond.as_ref().map(|b| format!(" of {}", plain(b))).unwrap_or_default();
        let text = format!("the network port {}{of} has no link", plain(&p.name));
        let next = "look at the cable and the switch, or switch the port off if it is no longer used";
        say(format!("port-{}/down", plain(&p.name)), Grade::Soon, text, next, 2 * MINUTE);
    }
    out
}
fn disk(d: &Disk, clock: u64, say: &mut impl FnMut(String, Grade, String, &'static str, u64)) {
    let name = plain(&d.name);
    let key = |k: &str| format!("disk-{name}/{k}");
    const REPLACE: &str = "check the backups, then replace it: kermanich node health";
    if d.errors > 0 {
        let text = format!("the disk {name} had {} new places that cannot be read", d.errors);
        say(key("errors"), Grade::Soon, text, REPLACE, 0);
    }
    let s = match &d.state {
        Measured::Known(s) => s,
        Measured::Missing(why) => {
            if d.known {
                let text = format!("the disk {name} answered before, and does not any more");
                say(key("silent"), Grade::Soon, text, "kermanich node health", 5 * MINUTE);
            }
            return say(key("unknown"), Grade::Unknown, why.clone(), "", 0);
        }
    };
    if clock.saturating_sub(s.at) > 24 * 60 * MINUTE {
        // It slept all the time. What it said is not wrong, and only old.
        say(key("unknown"), Grade::Unknown, "it was not asked for a day, because it sleeps".into(), "", 0);
    }
    if let Some(first) = s.failing.first() {
        say(key("failing"), Grade::Serious, format!("the disk {name} fails: {}", plain(first)), REPLACE, 0);
    }
    // Disks of a cloud know nothing of spare room and say 0 of 0. One where it is used up also says that it fails.
    let spare = s.spare.filter(|(left, limit)| *limit > 0 && left <= limit);
    if spare.is_some() || s.worn.is_some_and(|w| w >= WORN) {
        let how = match (spare, s.worn) {
            (Some((left, _)), _) => format!("{left} % of its spare room is left"),
            (_, w) => format!("{} % of its life is used", w.unwrap_or_default()),
        };
        say(key("worn"), Grade::Soon, format!("the disk {name} is worn: {how}"), REPLACE, 0);
    }
    if s.bad > 0 {
        let text = format!("the disk {name} has {} places that wait to be replaced", s.bad);
        say(key("places"), Grade::Soon, text, REPLACE, 0);
    }
}
