//! The texts on a pull request, from the plan files of all installations.
//!
//! Every word from a file is shown as code: there GitHub notifies nobody, makes no links and runs no
//! HTML, whatever the word says.
use crate::{Check, Outcome};
use kermanich_proto::exchange::{PlanFile, PlannedTarget};
use std::collections::{BTreeMap, BTreeSet};

/// In bytes, which are never fewer than characters. GitHub takes 65,535.
const MAX: usize = 60_000;
const MAX_WORD: usize = 400;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Show {
    Names,
    /// Only kinds and counts.
    Counts,
}
impl Show {
    pub fn of(public: bool, may_show_names: bool) -> Show {
        if public && !may_show_names { Show::Counts } else { Show::Names }
    }
}

pub struct View<'a> {
    /// The plans for this commit count, no others.
    pub commit: &'a str,
    /// Installations that have to answer. If it is empty, the check waits: nobody planned anything.
    pub expected: &'a [String],
    pub plans: &'a [PlanFile],
    pub show: Show,
}

/// What people see first.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Rank {
    Loses,
    Broken,
    Risky,
    Rest,
}

impl<'a> View<'a> {
    fn names(&self) -> BTreeSet<&'a str> {
        self.expected.iter().map(String::as_str).collect()
    }
    fn received(&self) -> Vec<&'a PlanFile> {
        let of = |n: &str| self.plans.iter().find(|p| p.installation == n && p.commit == self.commit);
        self.names().into_iter().filter_map(of).collect()
    }
    fn targets(&self) -> Vec<(&'a PlanFile, &'a PlannedTarget)> {
        self.received().into_iter().flat_map(|p| p.targets.iter().map(move |t| (p, t))).collect()
    }
    fn progress(&self) -> String {
        format!("plans received: {} of {}", self.received().len(), self.names().len())
    }
    fn missing(&self) -> String {
        let here: BTreeSet<_> = self.received().iter().map(|p| p.installation.as_str()).collect();
        let missing: Vec<_> = self.names().difference(&here).map(|n| code(n)).collect();
        match (missing.is_empty(), self.show) {
            (true, _) => String::new(),
            (_, Show::Counts) => format!("Waiting for {} more.\n", missing.len()),
            (_, Show::Names) => format!("Waiting for {}.\n", missing.join(", ")),
        }
    }
}

/// The single check for all installations.
pub fn check(v: &View) -> Check {
    let all = v.targets();
    let broken = all.iter().filter(|(_, t)| !t.broken.is_empty()).count();
    let loses: usize = all.iter().map(|(_, t)| t.loses.len()).sum();
    let (got, want) = (v.received().len(), v.names().len());
    let outcome = match () {
        () if broken > 0 => Outcome::Failure,
        () if got < want || want == 0 => Outcome::Waiting,
        () => Outcome::Success,
    };
    let mut title = v.progress();
    let mut summary = v.missing();
    if want == 0 {
        summary += "No installation is known that plans this repository.\n";
    }
    if broken > 0 {
        title += &format!(", {broken} broken");
        summary += &format!("\n**{}** The comment on the pull request says why.\n", targets(broken));
    }
    if loses > 0 {
        title += ", data would be lost";
        summary += &format!("\n{}", action(loses));
    }
    if outcome == Outcome::Success && loses == 0 {
        summary += "Every installation has a plan. The comment on the pull request shows them.\n";
    }
    Check { name: "kermanich".into(), id: "kermanich-plans".into(), outcome, title, summary }
}
fn targets(broken: usize) -> String {
    match broken {
        1 => "1 target cannot be planned.".into(),
        n => format!("{n} targets cannot be planned."),
    }
}
fn action(loses: usize) -> String {
    format!(
        "**Data would be lost ({loses}).** These steps wait after the merge until somebody signs them: \
         `kermanich approve <operation>`. If that is not wanted, change the files before the merge.\n"
    )
}

/// The one comment while the pull request is open.
pub fn comment(v: &View) -> String {
    let all = v.targets();
    let broken = all.iter().filter(|(_, t)| !t.broken.is_empty()).count();
    let loses: usize = all.iter().map(|(_, t)| t.loses.len()).sum();
    let mut out = format!(
        "### What this change would do\n\n{} for commit {}. {}",
        v.progress().replacen('p', "P", 1),
        code(v.commit),
        v.missing()
    );
    if broken > 0 {
        out += &format!("\n**{}** Nothing is deployed there until that is repaired.\n", targets(broken));
    }
    if loses > 0 {
        out += &format!("\n{}", action(loses));
    }
    if v.show == Show::Counts {
        return out + &counts(&all);
    }
    let mut rows = vec![];
    let mut quiet = 0;
    for (p, t) in &all {
        let place = format!("{} {}", code(&p.installation), code(&t.folder));
        let lines = ranked(t);
        quiet += lines.is_empty() as usize;
        rows.extend(lines.into_iter().map(|(rank, l)| (rank, format!("- {place}: {}\n", code(&l)))));
    }
    rows.sort_by_key(|r| r.0);
    list(&mut out, rows);
    if quiet > 0 {
        out += &format!("\nNothing changes in {quiet} of {} targets.\n", all.len());
    }
    out
}

/// The same comment after the merge. `v.commit` is the merge commit.
pub fn after_merge(v: &View) -> String {
    let all = v.targets();
    let mut rows = vec![];
    let (mut done, mut open, mut new) = (0, 0, 0);
    for (p, t) in &all {
        let place = format!("{} {}", code(&p.installation), code(&t.folder));
        let mut happened: Vec<&String> = t.happened.iter().collect();
        for (rank, l) in ranked(t) {
            let word = match happened.iter().position(|h| **h == l) {
                _ if rank == Rank::Broken => "could not be planned",
                Some(i) => {
                    happened.remove(i);
                    done += 1;
                    "done as planned"
                }
                None => {
                    open += 1;
                    "planned, not done so far"
                }
            };
            rows.push((rank, format!("- {place}: {} – {word}\n", code(&l))));
        }
        new += happened.len();
        rows.extend(
            happened.iter().map(|h| (Rank::Risky, format!("- {place}: {} – **not planned**\n", code(h)))),
        );
    }
    let mut out = format!(
        "### What happened after the merge\n\n{} for commit {}. {}\n\
         Done as planned: {done}. Planned, not done so far: {open}. Happened without being planned: {new}.\n",
        v.progress().replacen('p', "P", 1),
        code(v.commit),
        v.missing()
    );
    match v.show {
        Show::Counts => out += &counts(&all),
        Show::Names => {
            rows.sort_by_key(|r| r.0);
            list(&mut out, rows);
        }
    }
    out
}

/// Lines of one target with their rank. Whatever loses data is there, even if no line names it.
fn ranked(t: &PlannedTarget) -> Vec<(Rank, String)> {
    let mut out: Vec<(Rank, String)> = vec![];
    let unnamed = t.loses.iter().filter(|l| !t.lines.iter().any(|x| x.contains(l.as_str())));
    out.extend(unnamed.map(|l| (Rank::Loses, l.clone())));
    out.extend(t.broken.iter().map(|b| (Rank::Broken, b.clone())));
    for l in &t.lines {
        let names =
            |risky: &String| l.split_whitespace().any(|w| w.trim_end_matches([':', ',', '.']) == risky);
        let rank = match () {
            () if t.loses.iter().any(|x| !x.is_empty() && l.contains(x.as_str())) => Rank::Loses,
            () if t.risky.iter().any(names) => Rank::Risky,
            () => Rank::Rest,
        };
        out.push((rank, l.clone()));
    }
    out.sort_by_key(|r| r.0);
    out
}

/// Adds rows under their headings until the text is full, and says how much is missing.
fn list(out: &mut String, rows: Vec<(Rank, String)>) {
    let mut last = None;
    let total = rows.len();
    for (i, (rank, row)) in rows.iter().enumerate() {
        let heading = match rank {
            _ if last == Some(*rank) => "",
            Rank::Loses => "\n#### Loses data\n\n",
            Rank::Broken => "\n#### Cannot be planned\n\n",
            Rank::Risky => "\n#### Replaced, deleted or not planned\n\n",
            Rank::Rest => "\n#### Everything else\n\n",
        };
        if out.len() + heading.len() + row.len() > MAX - 500 {
            let lose = rows[i..].iter().filter(|r| r.0 == Rank::Loses).count();
            let lose = if lose > 0 { format!(", **{lose} of them lose data**") } else { String::new() };
            *out += &format!("\n…and {} more lines that do not fit here{lose}.\n", total - i);
            return;
        }
        last = Some(*rank);
        *out += heading;
        *out += row;
    }
}
/// For everybody's eyes: no name of an installation, a folder or an object.
fn counts(all: &[(&PlanFile, &PlannedTarget)]) -> String {
    let mut sum: BTreeMap<&str, u64> = BTreeMap::new();
    for (kind, n) in all.iter().flat_map(|(_, t)| &t.counts) {
        *sum.entry(kind).or_default() += u64::from(*n);
    }
    let mut out = String::from("\n");
    if all.iter().all(|(_, t)| t.lines.is_empty() && t.counts.is_empty()) {
        out += "No changes are planned.\n";
    }
    for (i, (kind, n)) in sum.iter().enumerate() {
        if out.len() > MAX / 2 {
            out += &format!("\n…and {} more kinds that do not fit here.\n", sum.len() - i);
            break;
        }
        out += &format!("- {}: {n}\n", code(kind));
    }
    out + "\nNames are hidden because everybody can read this repository.\n"
}

/// One word or line from a file, as code. The fence is longer than any run of backticks inside, and
/// line ends are gone, so nothing can get out of it.
pub fn code(s: &str) -> String {
    let odd = |c: char| {
        c.is_control()
            || matches!(c, '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}')
    };
    let mut clean: String = s.chars().take(MAX_WORD).map(|c| if odd(c) { '\u{fffd}' } else { c }).collect();
    if s.chars().nth(MAX_WORD).is_some() {
        clean.push('…');
    }
    if clean.trim().is_empty() {
        return "(empty)".into();
    }
    let longest = clean.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(longest + 1);
    let space = if longest > 0 || clean.starts_with(' ') || clean.ends_with(' ') { " " } else { "" };
    format!("{fence}{space}{clean}{space}{fence}")
}
