//! The backup server: a machine outside of the installation that keeps every version of every file, so that a
//! thief with the login of a database can hide its backups, but not remove them. This part decides which hidden
//! versions may go, or the disk would be full one day.
//!
//! Prior art: the lifecycle rules of S3 (`NoncurrentDays`, `ExpiredObjectDeleteMarker`), which count days only,
//! and the object lock of restic's rest-server (`--append-only`), which never removes anything. Here a check that
//! read the backup without the hidden version has to have been good as well.
pub mod server;
use kermanich_backup::versions::Version;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const HOUR: u64 = 3_600_000;
const DAY: u64 = 24 * HOUR;
/// So long a version stays after it was hidden, by the clock and by the number of our daily runs.
pub const HIDDEN_DAYS: u64 = 30;
/// A check older than this says nothing about today. It runs every week.
const CHECK_DAYS: u64 = 15;

/// What the side that reads writes after a good check, at `good/<path of the repository>`. Only the login `reader`
/// may write it. It speaks for that repository and for no other one.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Note {
    /// Start of the check, by the clock of this server. It read only what was visible then.
    pub at: u64,
    /// The oldest moment that can still be restored. A repository of restic does not say it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<u64>,
    /// The last backup was given up by whoever made it, so there is nothing to check any more and no newer note
    /// will come. It counts only while nothing is visible there: this server sees that itself.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub gone: bool,
    /// The database, for people. Nothing is decided by it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub of: Option<String>,
}
/// When this machine looked, one entry for each day. A clock that jumps ahead adds one entry and not thirty.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Runs(pub Vec<u64>);
impl Runs {
    pub fn add(&mut self, now: u64) {
        // After a clock that was wrong and is right again the last entries lie ahead. They count for nothing.
        self.0.retain(|r| *r <= now);
        if self.0.last().is_none_or(|r| r + 20 * HOUR <= now) {
            self.0.push(now);
        }
        let much = self.0.len().saturating_sub(3 * HIDDEN_DAYS as usize);
        self.0.drain(..much);
    }
    fn after(&self, time: u64) -> u64 {
        self.0.iter().filter(|r| **r > time).count() as u64
    }
}

/// The few files of pgBackRest that get another content in the same place. All others, and all of restic, are
/// written once.
fn changes(key: &str) -> bool {
    let name = key.rsplit('/').next().unwrap_or_default();
    ["backup.info", "backup.info.copy", "archive.info", "archive.info.copy"].contains(&name)
}
#[derive(Debug, Default, PartialEq)]
pub struct Go<'a> {
    pub go: Vec<&'a Version>,
    /// Files that had another content before, where nobody writes twice. A check that reads only a part would not
    /// see that the new content is junk. So all versions of them stay until a person looks, also when the junk
    /// was deleted again.
    pub odd: Vec<&'a str>,
}
/// What may go from one repository whose backups reach back `days`, or why nothing may. `all` is the whole list
/// of the server below `folder`, the newest version of each file first.
pub fn may_go<'a>(
    all: &'a [Version],
    folder: &str,
    days: u64,
    note: Option<&Note>,
    runs: &Runs,
    now: u64,
) -> Result<Go<'a>, String> {
    let note = note.ok_or("no check has been good yet")?;
    if note.at > now || note.since.is_some_and(|s| s > note.at) {
        return Err("the note of the last check cannot be true. Is the clock right?".into());
    }
    if note.gone && all.iter().any(|v| v.latest && !v.mark) {
        return Err("the last note says that nothing is wanted here, and there are files".into());
    }
    if !note.gone && note.at + CHECK_DAYS * DAY < now {
        return Err(format!("the last good check is {} days old", (now - note.at) / DAY));
    }
    // Somebody may have hidden all but the newest backup, and that one is good.
    if let Some(since) = note.since.filter(|s| s + days * DAY > now) {
        return Err(format!("the backups reach back {} days and not {days}", (now - since) / DAY));
    }
    let mut files: BTreeMap<&str, Vec<&Version>> = BTreeMap::new();
    for v in all {
        if folder.is_empty() || !v.key.strip_prefix(folder).is_some_and(|r| r.starts_with('/')) {
            return Err(format!("the list names {}, which is not in this folder", v.key));
        }
        files.entry(&v.key).or_default().push(v);
    }
    // Hidden long ago, and not needed for a check that began after that.
    let old = |hidden: u64| {
        hidden + HIDDEN_DAYS * DAY <= now && runs.after(hidden) >= HIDDEN_DAYS && note.at > hidden
    };
    let mut found = Go::default();
    for (key, of) in files {
        let right = of.iter().enumerate().all(|(n, v)| v.latest == (n == 0) && !v.id.is_empty());
        if !right || of.windows(2).any(|w| w[0].made < w[1].made) {
            return Err(format!("the versions of {key} have no clear order"));
        }
        let mut contents = of.iter().filter(|v| !v.mark).map(|v| &v.etag);
        let first = contents.next();
        if !changes(key) && contents.any(|e| e.is_empty() || Some(e) != first) {
            found.odd.push(key);
            continue;
        }
        found.go.extend(of.windows(2).filter(|w| old(w[0].made)).map(|w| w[1]));
        // Once nothing is left that it hides. While something is, removing it would bring that back.
        if let [only] = of[..]
            && only.mark
            && old(only.made)
        {
            found.go.push(only);
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;
    const START: u64 = 1_800_000_000_000;

    fn version(key: &str, id: &str, day: u64, mark: bool, latest: bool) -> Version {
        let etag = if mark { String::new() } else { id.into() };
        Version {
            key: format!("pg/orders/{key}"),
            id: id.into(),
            made: START + day * DAY,
            mark,
            latest,
            etag,
            size: 0,
        }
    }
    fn daily(to: u64) -> Runs {
        let mut r = Runs::default();
        (0..=to).for_each(|d| r.add(START + d * DAY));
        r
    }
    fn good(day: u64) -> Note {
        let since = Some(START + day.saturating_sub(20) * DAY);
        Note { at: START + day * DAY, since, gone: false, of: None }
    }
    fn ids(r: Result<Go, String>) -> Vec<String> {
        r.unwrap().go.into_iter().map(|v| v.id.clone()).collect()
    }
    /// Written on day 0, deleted by pgBackRest on day 10.
    fn expired() -> Vec<Version> {
        vec![version("a", "mark", 10, true, true), version("a", "old", 0, false, false)]
    }

    #[test]
    fn hidden_for_thirty_days_and_not_needed() {
        let all = [expired(), vec![version("b", "lives", 0, false, true)]].concat();
        let on = |day: u64, note: u64| {
            may_go(&all, "pg/orders", 14, Some(&good(note)), &daily(day), START + day * DAY)
        };
        assert!(ids(on(39, 38)).is_empty(), "29 days");
        assert_eq!(ids(on(40, 38)), ["old"], "the mark stays, or the file would be back");
        let rest = [version("a", "mark", 10, true, true)];
        assert_eq!(
            ids(may_go(&rest, "pg/orders", 14, Some(&good(38)), &daily(41), START + 41 * DAY)),
            ["mark"]
        );
        let one = [version("b", "lives", 0, false, true)];
        assert!(
            ids(may_go(&one, "pg/orders", 14, Some(&good(98)), &daily(99), START + 99 * DAY)).is_empty(),
            "what is visible never goes, however old it is"
        );
    }
    #[test]
    fn nothing_goes_without_a_good_check() {
        let all = expired();
        let now = START + 60 * DAY;
        let ask = |n: Option<Note>| may_go(&all, "pg/orders", 14, n.as_ref(), &daily(60), now);
        assert!(ask(None).unwrap_err().contains("no check"));
        assert!(ask(Some(good(44))).unwrap_err().contains("16 days old"));
        assert!(ask(Some(good(61))).unwrap_err().contains("clock"));
        let short = Note { since: Some(START + 58 * DAY), ..good(59) };
        assert!(ask(Some(short)).unwrap_err().contains("reach back 2 days"), "a thief left only the newest");
        assert_eq!(ids(ask(Some(good(59)))), ["old"]);
    }
    #[test]
    fn a_place_that_nobody_wants_any_more() {
        // All of it was deleted on day 10, and the note of that day stays the last one.
        let note = Note { since: None, gone: true, ..good(11) };
        let ask = |all: &[Version], n: &Note, day: u64| {
            may_go(all, "pg/orders", 14, Some(n), &daily(day), START + day * DAY)
                .map(|g| g.go.iter().map(|v| v.id.clone()).collect::<Vec<_>>())
        };
        assert_eq!(ask(&expired(), &note, 39), Ok(vec![]), "29 days, as for every other file");
        assert_eq!(ask(&expired(), &note, 90), Ok(vec!["old".into()]), "however old the note is");
        assert!(ask(&expired(), &Note { gone: false, ..note.clone() }, 90).is_err());
        assert_eq!(
            ask(&expired(), &Note { at: START + 9 * DAY, ..note.clone() }, 90),
            Ok(vec![]),
            "from before"
        );
        let lives = [expired(), vec![version("b", "lives", 0, false, true)]].concat();
        assert!(ask(&lives, &note, 90).unwrap_err().contains("there are files"));
    }
    #[test]
    fn junk_over_a_good_file_removes_nothing() {
        let ask = |all: &[Version]| {
            let r = may_go(all, "pg/orders", 14, Some(&good(99)), &daily(100), START + 100 * DAY);
            let f = r.unwrap();
            (f.go.iter().map(|v| v.id.clone()).collect::<Vec<_>>(), f.odd.len())
        };
        let junk = |day, latest| version("data/1", "junk", day, false, latest);
        let mark = |day, latest| version("data/1", "mark", day, true, latest);
        let good = version("data/1", "good", 0, false, false);
        let nothing = (vec![], 1);
        assert_eq!(ask(&[junk(40, true), good.clone()]), nothing, "the check may have read other files");
        assert_eq!(ask(&[junk(41, true), mark(40, false), good.clone()]), nothing, "deleted, then written");
        assert_eq!(ask(&[mark(41, true), junk(40, false), good.clone()]), nothing, "written, then deleted");
        // restic names a file after its content and may write one again that it had removed.
        let mut same = junk(41, true);
        same.etag = good.etag.clone();
        assert_eq!(ask(&[same, mark(40, false), good]), (vec!["mark".into(), "good".into()], 0));
        let info = |id, day, latest| version("backup/main/backup.info", id, day, false, latest);
        assert_eq!(ask(&[info("new", 40, true), info("old", 0, false)]), (vec!["old".into()], 0));
    }
    #[test]
    fn a_check_from_before_the_delete_proves_nothing() {
        // Deleted on day 40, the last check began on day 39.
        let all = [version("a", "mark", 40, true, true), version("a", "old", 0, false, false)];
        let mut note = good(39);
        for day in 70..=100 {
            let r = may_go(&all, "pg/orders", 14, Some(&note), &daily(day), START + day * DAY);
            assert!(r.is_err(), "it is too old by then: {r:?}");
        }
        note.at = START + 69 * DAY;
        assert_eq!(ids(may_go(&all, "pg/orders", 14, Some(&note), &daily(70), START + 70 * DAY)), ["old"]);
    }
    #[test]
    fn a_clock_that_jumps_removes_nothing() {
        let all = expired();
        let mut runs = daily(12);
        let ahead = START + 200 * DAY;
        // The machine that checks has the same wrong clock.
        let note = Note { at: ahead - HOUR, since: Some(ahead - 20 * DAY), gone: false, of: None };
        for hour in 0..48 {
            runs.add(ahead + hour * HOUR);
            assert!(ids(may_go(&all, "pg/orders", 14, Some(&note), &runs, ahead + hour * HOUR)).is_empty());
        }
        runs.add(START + 13 * DAY);
        assert_eq!(runs, daily(13), "and the wrong days do not count later");
        let mut often = Runs::default();
        (0..100).for_each(|n| often.add(START + n * HOUR));
        assert_eq!(often.0.len(), 5, "a person who calls it often does not make days");
    }
    #[test]
    fn an_odd_list_removes_nothing() {
        let ask = |all: &[Version]| {
            may_go(all, "pg/orders", 14, Some(&good(59)), &daily(60), START + 60 * DAY).map(|v| v.go.len())
        };
        let mut other = expired();
        other[1].key = "pg/orders-2/a".into();
        assert!(ask(&other).unwrap_err().contains("not in this folder"));
        let mut order = expired();
        order.reverse();
        assert!(ask(&order).unwrap_err().contains("no clear order"));
        let mut two = expired();
        two[1].latest = true;
        assert!(ask(&two).is_err());
        assert_eq!(ask(&[]), Ok(0));
    }
    /// A thief hides everything on some day and goes on writing rubbish. Whatever was good before stays, as long
    /// as no check of the rubbish is good.
    #[test]
    fn a_thief_empties_nothing() {
        let mut all = vec![];
        for n in 0..50 {
            all.push(version(&format!("{n}"), "rubbish", 41, false, true));
            all.push(version(&format!("{n}"), "mark", 40, true, false));
            all.push(version(&format!("{n}"), "good", n % 40, false, false));
        }
        for day in 41..400 {
            let r = may_go(&all, "pg/orders", 14, Some(&good(39)), &daily(day), START + day * DAY);
            assert!(r.map_or(true, |f| f.go.is_empty()), "day {day}");
        }
    }
}
