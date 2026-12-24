//! When backups of volumes are made, and which of them go (`core/spec16-volume-backup.md`, sections 4, 6 and 7).
//!
//! A history is a row of backups in one repository of restic. The machines make them, and only the member that leads
//! begins a repository and takes something away. Both do only what is written down here first.
//!
//! Prior art: Velero (`pkg/controller/schedule_controller.go`, `gc_controller.go`), whose backups go by the clock
//! alone. Here the last good one stays, and nothing goes while no new one comes. restic's `--keep-…` believes the
//! times that the machines wrote, so it is not used.
use crate::{
    backup,
    builtin::{Context, call, cron::rfc3339, set},
    db::{NodeRow, Row, SourceRow, Tx, View, VolumeRow},
    nodes::MachineRow,
    past::PastRow,
    people,
    why::{duration, room},
    world::sleep_ms,
};
use kermanich_model::{Id, Loss, Object, State, Value, units};
use kermanich_proto::{
    Fault,
    backup::{
        Adoption, BACKS_UP, BackupOrder, BackupSaid, BackupSource, BackupTested, Chore, ChoreDone, ChoreKind,
        Found, HandedKey, Made, Moves, Rights, TestEnd, is_hash,
    },
    cluster::{BackupView, ClusterReply, ClusterRequest, Role},
    engine::{Effect, Next, Step, Subject},
    node::{VolumeIs, VolumeWant},
    secrets::{PlacedBackup, PlacedCopy, Recipe, Reply, Request, VersionRef},
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// The format that this came with. Older cores would not look at the rows.
const SINCE: u32 = 3;
const LOOK_MS: u64 = 10_000;
const MINUTE: u64 = 60_000;
const HOUR: u64 = 60 * MINUTE;
const DAY: u64 = 24 * HOUR;
/// A run is allowed for so long, and longer again as long as its machine is there.
const RUN_MS: u64 = 2 * HOUR;
/// A signature is good for 15 minutes, and clocks differ. After that nobody can write there any more.
const ECHO_MS: u64 = 20 * MINUTE;
/// How long the member may take for a chore. It ends its program an hour earlier by itself.
pub const TIDYING_MS: u64 = 12 * HOUR;
/// The same for the others, which take away nothing.
const CHORE_MS: u64 = HOUR;
const TIDY_MS: u64 = 7 * DAY;
/// Members are set up one after the other. If the lead moves in between, the place seems to change to and fro.
const MOVE_MS: u64 = HOUR;
/// Shorter than the time between two visits of the member, which is five minutes.
const BEGIN_AGAIN_MS: u64 = 4 * MINUTE;
/// Linux writes times in steps, so a change can look like none (section 2).
const WHOLE_MS: u64 = 30 * DAY;
/// A backup that nobody has ever brought back is a hope.
const TEST_MS: u64 = 7 * DAY;
const CHECK_MS: u64 = 7 * DAY;
/// So much of the data is read each time, other files each time, and all of a smaller one.
const CHECK_PART: &str = "5G";
const CHECK_ALL: &str = "100%";
/// When a person has to hear that no test was good for so long.
pub const TESTED_MS: u64 = 14 * DAY;
/// No more moments than this in one history.
const MOST: u64 = 1000;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HistoryRow {
    #[serde(skip)]
    pub rev: u64,
    pub volume: Id,
    pub number: u32,
    /// In the words of a person, also when the volume is gone: `/shop/Volume/uploads`.
    pub name: String,
    /// The password of the repository. Its namespace is the one that the backups belong to.
    pub key: VersionRef,
    /// `made_at` of that namespace.
    #[serde(default)]
    pub space: u64,
    /// When it was made, and since when it is gone, in milliseconds. 0: not known, or not gone.
    #[serde(default)]
    pub space_since: u64,
    #[serde(default)]
    pub space_gone: u64,
    /// A later namespace that may read them as well, because an owner of the installation has said so.
    #[serde(default)]
    pub heir: Option<(Id, u64)>,
    #[serde(default)]
    pub key_made: bool,
    /// The place in which a backup of the control plane holds this password. Empty: none does yet.
    #[serde(default)]
    pub place: String,
    /// The repository is there.
    #[serde(default)]
    pub begun: bool,
    /// Milliseconds. `None`: no new ones are made.
    #[serde(default)]
    pub every: Option<u64>,
    pub keep: u64,
    /// The oldest first.
    #[serde(default)]
    pub backups: Vec<Kept>,
    #[serde(default)]
    pub run: Option<Run>,
    #[serde(default)]
    pub last: Option<Try>,
    /// When every file was read the last time.
    #[serde(default)]
    pub whole_at: u64,
    /// A test on the machine that has made the backup.
    #[serde(default)]
    pub testing: Option<Testing>,
    /// The last one in which everything came back.
    #[serde(default)]
    pub tested: Option<Tested>,
    /// When the last one ended, good or not.
    #[serde(default)]
    pub test_at: u64,
    /// Why the last one was not good. Empty: it was, or there was none.
    #[serde(default)]
    pub untested: String,
    /// It did not come back, or as something else. `false`: nobody knows.
    #[serde(default)]
    pub broken: bool,
    /// The last good look of the member at the data, the last one at all, and what was wrong with that.
    #[serde(default)]
    pub checked: u64,
    #[serde(default)]
    pub check_at: u64,
    #[serde(default)]
    pub unsound: String,
    /// A person wants all of it to be read.
    #[serde(default)]
    pub check_all: bool,
    /// Until then a member may have the password for a person, because somebody has signed that.
    #[serde(default)]
    pub open_until: u64,
    /// The member that has asked for it.
    #[serde(default)]
    pub open_to: Option<Id>,
    #[serde(default)]
    pub chore: Option<Doing>,
    /// When the list was read to its end the last time.
    #[serde(default)]
    pub looked_at: u64,
    #[serde(default)]
    pub tidied_at: u64,
    /// Why nobody knows what is there. Empty: the list was read.
    #[serde(default)]
    pub trouble: String,
    /// Why old ones could not be taken away the last time. Empty: they could.
    #[serde(default)]
    pub untidy: String,
    /// Backups in the place that this core does not know. They stay.
    #[serde(default)]
    pub strange: u32,
    /// Its volume is gone, since then.
    #[serde(default)]
    pub gone: Option<u64>,
    /// How many times the member has looked since then. It does that once a day, also when the clock has jumped.
    #[serde(default)]
    pub days: u64,
    /// How far the run with this ID is, or its test.
    #[serde(default)]
    pub moves: Option<(Id, Moves)>,
    /// Another number goes on.
    #[serde(default)]
    pub closed: bool,
    /// The member that leads has taken away what was left of its repository, after the last backup.
    #[serde(default)]
    pub ended: bool,
    /// Nothing of it is in the place any more, and nothing will come. Its password goes, and then this row.
    #[serde(default)]
    pub over: bool,
    /// The whole installation came back from a time before now, and nobody has looked into the place since. So more can
    /// have happened than this row says.
    #[serde(default)]
    pub restored: bool,
    /// Nobody knows whether `place` is the right one. An empty one proves nothing then.
    #[serde(default)]
    pub guessed: bool,
    /// The place had a backup of the control plane from this moment. 0: nobody knows of one.
    #[serde(default)]
    pub known_since: u64,
    /// Backups in the place that this core does not know, and has not asked about yet.
    #[serde(default)]
    pub unread: BTreeSet<String>,
    /// Those that the password did not open today. Most likely nobody here made them.
    #[serde(default)]
    pub foreign: BTreeSet<String>,
    /// Since when the backups of the installation go to another place than this one. 0: they do not.
    #[serde(default)]
    pub left: u64,
    /// Another installation has made the repository under this number. So nothing is ever done there.
    #[serde(default)]
    pub taken: bool,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Kept {
    pub id: String,
    /// By the clock of the core, never by that of the machine.
    pub at: u64,
    pub files: u64,
    pub bytes: u64,
    /// How large the disk was. Files with holes in them can be larger than it.
    #[serde(default)]
    pub disk: u64,
    /// The member that leads has found it in the place. Until then only the machine says so.
    pub seen: bool,
    /// It was looked for and is not there.
    #[serde(default)]
    pub lost: bool,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Run {
    pub id: Id,
    pub node: Id,
    pub since: u64,
    /// Until then the machine may write.
    pub until: u64,
    pub whole: bool,
    /// The machine is told to end it.
    #[serde(default)]
    pub stop: bool,
    /// The run of the test that follows it.
    #[serde(default)]
    pub test: Option<Id>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Testing {
    pub id: Id,
    pub node: Id,
    pub since: u64,
    pub until: u64,
    /// The time of the backup.
    pub of: u64,
    #[serde(default)]
    pub stop: bool,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tested {
    /// The time of the backup, and when it had come back.
    pub of: u64,
    pub at: u64,
    pub took_ms: u64,
    pub files: u64,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Try {
    pub at: u64,
    pub ended: u64,
    pub took_ms: u64,
    pub sent: u64,
    /// Empty: it was good.
    pub why: String,
}
/// What the member that leads does now.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Doing {
    /// An answer has to name it.
    #[serde(default)]
    pub id: Option<Id>,
    /// Backups that it has to describe.
    #[serde(default)]
    pub read: BTreeSet<String>,
    pub node: Id,
    pub since: u64,
    pub until: u64,
    pub what: ChoreKind,
}
impl Row for HistoryRow {
    const TABLE: &'static str = "histories";
    fn key(&self) -> String {
        format!("{}/{:06}", self.volume, self.number)
    }
    fn rev(&mut self) -> &mut u64 {
        &mut self.rev
    }
}
impl HistoryRow {
    fn new(volume: &Id, (namespace, space): (&Id, u64), name: String, number: u32, keep: u64) -> HistoryRow {
        HistoryRow {
            rev: 0,
            volume: volume.clone(),
            number,
            name,
            key: VersionRef { namespace: namespace.clone(), secret: Id::fresh(), version: 1 },
            space,
            space_since: 0,
            space_gone: 0,
            heir: None,
            key_made: false,
            place: String::new(),
            begun: false,
            every: None,
            keep,
            backups: vec![],
            run: None,
            last: None,
            whole_at: 0,
            testing: None,
            tested: None,
            test_at: 0,
            untested: String::new(),
            broken: false,
            checked: 0,
            check_at: 0,
            unsound: String::new(),
            check_all: false,
            open_until: 0,
            open_to: None,
            chore: None,
            looked_at: 0,
            tidied_at: 0,
            trouble: String::new(),
            untidy: String::new(),
            strange: 0,
            gone: None,
            days: 0,
            moves: None,
            closed: false,
            ended: false,
            over: false,
            restored: false,
            guessed: false,
            known_since: 0,
            unread: BTreeSet::new(),
            foreign: BTreeSet::new(),
            left: 0,
            taken: false,
        }
    }
    /// The one after it, which begins with nothing.
    fn after(&self) -> HistoryRow {
        let space = (&self.key.namespace, self.space);
        let new = HistoryRow::new(&self.volume, space, self.name.clone(), self.number + 1, self.keep);
        HistoryRow { every: self.every, heir: self.heir.clone(), gone: self.gone, ..new }
    }
    fn end(&mut self, now: u64, disk: u64, made: Result<Made, String>) {
        let Some(run) = self.run.take() else { return };
        let mut t = Try { at: run.since, ended: now, took_ms: 0, sent: 0, why: String::new() };
        match made {
            Ok(m) if is_hash(&m.snapshot) && !self.backups.iter().any(|b| b.id == m.snapshot) => {
                (t.took_ms, t.sent) = (m.took_ms, m.sent);
                if run.whole {
                    self.whole_at = run.since;
                }
                let new = Kept {
                    id: m.snapshot,
                    at: run.since,
                    files: m.files,
                    bytes: m.bytes,
                    disk,
                    seen: false,
                    lost: false,
                };
                self.backups.push(new);
                self.testing = run.test.map(|id| Testing {
                    id,
                    node: run.node,
                    since: now,
                    until: now + RUN_MS,
                    of: run.since,
                    stop: false,
                });
            }
            Ok(_) => t.why = "the machine gave no name of a new backup".into(),
            Err(why) => t.why = if why.is_empty() { "the machine did not say why".into() } else { why },
        }
        self.last = Some(t);
    }
    fn end_test(&mut self, now: u64, took_ms: u64, end: &TestEnd) {
        let Some(t) = self.testing.take() else { return };
        (self.test_at, self.untested, self.broken) = (now, String::new(), false);
        match end {
            TestEnd::Same { files } => {
                self.tested = Some(Tested { of: t.of, at: now, took_ms, files: *files })
            }
            TestEnd::Failed(why) => (self.untested, self.broken) = (why.clone(), true),
            TestEnd::NotTried(why) => self.untested = why.clone(),
        }
    }
    /// The first backup, then once a week. After one that was not good again with the next backup a day later.
    fn wants_test(&self, now: u64) -> bool {
        let pause = if self.untested.is_empty() { TEST_MS } else { DAY };
        // It ended some time after its backup, and the backup at the same time of another day must not miss it.
        now.saturating_sub(self.test_at) + 4 * HOUR >= pause
    }
    /// Is there a doubt that the new ones can come back?
    fn in_doubt(&self) -> bool {
        self.broken || !self.unsound.is_empty()
    }
    /// How much of it is read now. `None`: it is not time for it.
    fn check(&self, now: u64) -> Option<String> {
        if self.check_all {
            return Some(CHECK_ALL.into());
        }
        let some = self.backups.iter().any(|b| b.seen);
        let due = now.saturating_sub(self.check_at) >= if self.unsound.is_empty() { CHECK_MS } else { DAY };
        (some && due).then(|| CHECK_PART.into())
    }
    /// Nobody writes there now, and no signature from before is good any more.
    fn is_quiet(&self, now: u64) -> bool {
        self.run.is_none() && self.last.as_ref().is_none_or(|l| l.ended + ECHO_MS <= now)
    }
    /// Another one goes on, or its volume cannot come back. And there is no backup, also none that is not known here.
    fn is_done_with(&self, now: u64) -> bool {
        let late = self.closed || self.gone.is_some_and(|g| now.saturating_sub(g) > self.keep);
        late && self.run.is_none() && self.testing.is_none() && self.backups.is_empty() && self.strange == 0
    }
    /// The backups that nobody needs any more. All rules of section 7 are here, and nowhere else.
    fn may_go(&self, now: u64, next: Option<&HistoryRow>) -> BTreeSet<String> {
        let seen: Vec<&Kept> = self.backups.iter().filter(|b| b.seen).collect();
        let ids = |l: &[&Kept]| l.iter().map(|b| b.id.clone()).collect();
        if let Some(gone) = self.gone {
            // Half of the time has to be real days: a clock that jumped ahead must not take all of them at once.
            let over = now.saturating_sub(gone) > self.keep && self.days >= self.keep / DAY / 2;
            return if over { ids(&seen) } else { BTreeSet::new() };
        }
        let fresh = |h: &HistoryRow| {
            let every = h.every.unwrap_or(0);
            h.backups
                .iter()
                .rev()
                .find(|b| b.seen)
                .is_some_and(|b| now.saturating_sub(b.at) <= 2 * every + HOUR)
        };
        // While no new ones come, or nobody knows whether they are any good, the old ones are all that there is.
        let goes_on = if self.closed { next.unwrap_or(self) } else { self };
        if !fresh(goes_on) || goes_on.in_doubt() {
            return BTreeSet::new();
        }
        // A clock that jumped ahead makes all of them look old. So half of what should be there stays in any case.
        let every = self.every.or(next.and_then(|n| n.every)).unwrap_or(DAY).max(1);
        let floor = if self.closed { 0 } else { (self.keep / every / 2).max(1) as usize };
        let old = seen.len().saturating_sub(floor);
        let mut go: Vec<&Kept> = vec![];
        for (i, b) in seen.iter().enumerate().take(old) {
            // An emptied volume must not empty its backups.
            let emptied = seen.get(i + 1).is_some_and(|n| n.files < b.files / 2 || n.bytes < b.bytes / 2);
            if now.saturating_sub(b.at) > self.keep && !emptied {
                go.push(b);
            }
        }
        ids(&go)
    }
    /// May this namespace read them?
    fn is_of(&self, namespace: &(Id, u64)) -> bool {
        (self.key.namespace == namespace.0 && self.space == namespace.1)
            || self.heir.as_ref() == Some(namespace)
    }
    /// Backups that somebody has to describe. Not while a machine may still say itself that it has made one.
    fn unknown(&self, now: u64) -> BTreeSet<String> {
        let known = |id: &&String| self.backups.iter().any(|b| b.id == **id);
        let quiet = self.is_quiet(now);
        self.unread.iter().filter(|id| quiet && !known(id)).cloned().collect()
    }
    /// Backups that this core did not know: it came back from a time before them, or their machine could not say any
    /// more that it had made them.
    fn take_in(&mut self, now: u64, asked: &BTreeSet<String>, found: &[Found]) {
        let ours = |id: &String| found.iter().any(|f| f.id == *id);
        self.foreign.extend(asked.iter().filter(|id| !ours(id)).cloned());
        for f in found.iter().filter(|f| asked.contains(&f.id)) {
            if !self.backups.iter().any(|b| b.id == f.id) {
                let (id, at) = (f.id.clone(), f.at.min(now));
                let (files, bytes) = (f.files, f.bytes);
                self.backups.push(Kept { id, at, files, bytes, disk: 0, seen: true, lost: false });
                // A person has the whole time to find it.
                (self.gone, self.days) = (self.gone.map(|_| now), 0);
            }
        }
        self.backups.sort_by_key(|b| b.at);
    }
    /// Those that a volume can begin with. Not one that is being taken away.
    fn offered(&self) -> impl Iterator<Item = &Kept> {
        let goes = |b: &Kept| match self.chore.as_ref().map(|c| &c.what) {
            Some(ChoreKind::Tidy { snapshots }) => snapshots.contains(&b.id),
            _ => false,
        };
        self.backups.iter().filter(move |b| b.seen && !goes(b))
    }
    /// The member could not do its chore.
    fn failed(&mut self, now: u64, what: &ChoreKind, why: String) {
        let why = if why.is_empty() { "it did not say why".into() } else { why };
        if let ChoreKind::Check { .. } = what {
            // Something can be wrong in the place, or it did not answer. Both times: again in a day.
            (self.unsound, self.check_at, self.looked_at) = (why, now, 0);
            self.check_all = false;
        } else if let ChoreKind::Tidy { .. } = what {
            // Again in a day, and until then there is time for new backups. Some may be gone, so somebody looks soon.
            (self.untidy, self.looked_at) = (why, 0);
            self.tidied_at = (now + DAY).saturating_sub(TIDY_MS);
        } else {
            self.trouble = why;
        }
    }
    /// Empty as long as nobody knows.
    fn far(&self, run: &Id) -> String {
        let its = self.moves.as_ref().filter(|(id, m)| id == run && m.of > 0);
        its.map(|(_, m)| m.to_string()).unwrap_or_default()
    }
    /// One line for a person.
    fn words(&self) -> String {
        let far = self.run.as_ref().map(|r| self.far(&r.id)).unwrap_or_default();
        if far.is_empty() {
            self.last_words()
        } else {
            format!("{}. One is being made: {far}", self.last_words())
        }
    }
    fn last_words(&self) -> String {
        let good = self.backups.iter().rev().find(|b| !b.lost).map(|b| {
            let size = room(b.bytes);
            format!("the last good one is from {}, {} files, {size}", rfc3339(b.at), b.files)
        });
        let good = good.unwrap_or_else(|| "there is none yet".into());
        let failed = self.last.as_ref().filter(|l| !l.why.is_empty());
        if let Some(l) = failed {
            return format!("behind: the try of {} failed, because {}. {good}", rfc3339(l.at), l.why);
        }
        if self.every.is_none() {
            return if self.backups.is_empty() {
                String::new()
            } else {
                format!("no new ones are made. {good}")
            };
        }
        if self.place.is_empty() {
            return format!("waits for a backup of the control plane with its key. {good}");
        }
        if self.left > 0 {
            return format!(
                "the place of the backups has changed, and it goes on there within two hours. {good}"
            );
        }
        if !self.trouble.is_empty() {
            return format!("not known: {}. {good}", self.trouble);
        }
        if !self.begun {
            return format!("waits for the member that leads to make its repository. {good}");
        }
        let lost = self.backups.iter().filter(|b| b.lost).count();
        if lost > 0 {
            return format!("{lost} of its backups are not in {} any more. {good}", self.place);
        }
        if !self.unsound.is_empty() {
            return format!("{good}. In {} something is wrong with it: {}", self.place, self.unsound);
        }
        if let Some((took, every)) = self.slow() {
            let (took, every) = (duration(took), duration(every));
            return format!("{good}. It takes {took}, and one is due every {every}: write a longer `every`");
        }
        if !self.untidy.is_empty() {
            return format!("{good}. Old ones could not be taken away: {}", self.untidy);
        }
        good
    }
    /// How long one takes, and how often one is due, when that is more than half of the time.
    fn slow(&self) -> Option<(u64, u64)> {
        let took = self.last.as_ref().filter(|l| l.why.is_empty())?.took_ms;
        self.every.filter(|e| took > e / 2).map(|e| (took, e))
    }
    /// What is known about its way back.
    fn proof(&self) -> String {
        let last = self.tested.as_ref().map(|t| {
            let (files, took) = (t.files, duration(t.took_ms));
            format!("the backup of {} came back in {took}: {files} files, all equal", rfc3339(t.of))
        });
        let now = match (&self.testing, self.broken, self.untested.as_str()) {
            (Some(t), ..) => {
                let far = Some(self.far(&t.id)).filter(|f| !f.is_empty());
                let far = far.map(|f| format!(", and comes back for that: {f}")).unwrap_or_default();
                format!("the backup of {} is being tested{far}", rfc3339(t.of))
            }
            (_, true, why) => format!("FAILED on {}: {why}", rfc3339(self.test_at)),
            (_, false, "") => String::new(),
            (_, false, why) => format!("not tested on {}: {why}", rfc3339(self.test_at)),
        };
        match (now.is_empty(), last) {
            (true, last) => last.unwrap_or_default(),
            (false, None) => now,
            (false, Some(last)) => format!("{now}. Before that, {last}"),
        }
    }
    /// What a person has to hear about it, with the end of its name and since when.
    fn trouble_of(&self, now: u64) -> Vec<(&'static str, String, u64)> {
        let mut l = vec![];
        let Some(every) = self.every.filter(|_| !self.closed && self.gone.is_none()) else { return l };
        let good = self.backups.iter().rev().find(|b| !b.lost).map(|b| b.at);
        // Its password was named when it began.
        let since = good.unwrap_or(self.key.secret.millis());
        if now.saturating_sub(since) > 2 * every {
            let last = match good {
                Some(at) => format!("the last backup of {} is {} old", self.name, duration(now - at)),
                None => format!("there is no backup of {}", self.name),
            };
            l.push(("behind", last, since + 2 * every));
        }
        if self.broken {
            l.push((
                "test",
                format!("the backup of {} does not come back: {}", self.name, self.untested),
                self.test_at,
            ));
        } else if let Some(last) = self.tested.as_ref().map(|t| t.at).or(self.backups.first().map(|b| b.at))
            && now.saturating_sub(last) > TESTED_MS
        {
            let why = if self.untested.is_empty() { String::new() } else { format!(": {}", self.untested) };
            let text =
                format!("the backup of {} was not tested for {}{why}", self.name, duration(now - last));
            l.push(("test", text, last + TESTED_MS));
        }
        if !self.unsound.is_empty() {
            let text = format!(
                "something is wrong with the backups of {} in {}: {}",
                self.name, self.place, self.unsound
            );
            l.push(("check", text, self.check_at));
        }
        l
    }
    /// The next moment for a backup. Each volume has its own place in `every`, so they do not all come at once.
    fn next(&self) -> Option<u64> {
        let every = self.every?;
        let Some(l) = &self.last else { return Some(0) };
        if !l.why.is_empty() {
            return Some(l.ended + (every / 4).min(HOUR));
        }
        let own =
            u64::from_str_radix(&Value::text(self.volume.as_str()).digest()[..12], 16).unwrap_or(0) % every;
        Some(l.at.saturating_sub(own) / every * every + own + every)
    }
}

/// `every` and `keep`, in milliseconds.
pub fn rule(o: &Object) -> Option<(u64, u64)> {
    let b = o.spec.get("backup").filter(|b| **b != Value::Null)?;
    let ms = |f: &str| b.get(f).and_then(Value::as_text).and_then(units::duration);
    Some((ms("every")?, ms("keep")?))
}
/// The step of a `Volume` that sets its rule.
pub const STEP: &str = "set-backup";
/// An operation of a `Volume`, and its step. It comes here only with the signature.
pub const HAND_OUT: &str = "backup-key";
const OPEN_MS: u64 = HOUR;
/// The backup that a lost disk can come back from.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Good {
    at: u64,
    files: u64,
    bytes: u64,
    /// Why its last trial failed. Empty: it did not, or there was none yet.
    failed: String,
}
/// What its controller sees of them.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Seen {
    /// `None`: no new ones are made.
    rule: Option<(u64, u64)>,
    keep: u64,
    some: bool,
    /// The moments of all that were found in the place, the newest first.
    #[serde(default)]
    all: Vec<String>,
    /// The newest of them.
    #[serde(default)]
    newest: Option<Good>,
    /// For a person. Empty: there is nothing to say.
    text: String,
    #[serde(default)]
    proof: String,
}
/// For the alerts: the end of the name, the text, the volume, and since when.
pub fn troubles(v: &View, now: u64) -> Vec<(String, String, Id, u64)> {
    let of = |h: HistoryRow| {
        let name = h.name.trim_start_matches('/').to_owned();
        let one = |(end, text, since)| (format!("{name}/{end}"), text, h.volume.clone(), since);
        h.trouble_of(now).into_iter().map(one).collect::<Vec<_>>()
    };
    v.rows::<HistoryRow>("").into_iter().flat_map(of).collect()
}
pub fn look(v: &View, volume: &Id) -> Seen {
    let Some(h) = current(v, volume) else { return Seen::default() };
    let histories = of(v, volume);
    let one = |h: &HistoryRow, b: &Kept| Good {
        at: b.at,
        files: b.files,
        bytes: b.bytes,
        failed: if h.broken { h.untested.clone() } else { String::new() },
    };
    let there = histories.iter().flat_map(|h| h.offered().map(move |b| (h, b)));
    let newest = there.max_by_key(|(_, b)| b.at).map(|(h, b)| one(h, b));
    // Their passwords stay too, and somebody may ask why.
    let doubt = |h: &&HistoryRow| h.closed && h.key_made && !h.taken && (h.restored || h.guessed);
    let doubt: BTreeSet<&str> = histories.iter().filter(doubt).map(|h| h.place.as_str()).collect();
    let mut text = h.words();
    if !doubt.is_empty() {
        let dot = if text.is_empty() { "" } else { ". " };
        let places = doubt.into_iter().collect::<Vec<_>>().join(", ");
        text += &format!(
            "{dot}From before the restore there can be more in {places} than is known here, so their password stays"
        );
    }
    let every: Vec<Kept> = histories.into_iter().flat_map(|h| h.backups).collect();
    let mut at: Vec<u64> = every.iter().filter(|b| b.seen).map(|b| b.at).collect();
    at.sort_unstable_by(|a, b| b.cmp(a));
    let all = at.into_iter().map(moment).collect();
    Seen {
        rule: h.every.map(|e| (e, h.keep)),
        keep: h.keep,
        some: !every.is_empty(),
        all,
        newest,
        text,
        proof: h.proof(),
    }
}
impl Seen {
    #[cfg(test)]
    pub fn said(&self) -> (&str, &str) {
        (&self.text, &self.proof)
    }
    pub fn never_as_a_disk(&mut self) {
        self.newest = None;
    }
    /// What a person can answer when the disk is lost, and what they read about its backup. `empty`: a disk with nothing
    /// on it is one of the ways.
    pub fn ways(&self, label: &str, empty: bool) -> (Vec<String>, String) {
        let mut l = vec!["look-again".to_owned()];
        let mut text = String::new();
        if let Some(b) = &self.newest {
            let (t, what) = (moment(b.at), format!("{} files, {}", b.files, room(b.bytes)));
            let new = format!("a new Volume with `from: {label}@backup/{t}`");
            if b.failed.is_empty() {
                l.push(format!("{BACK}@{t}"));
                text = format!(
                    ". `{BACK}@{t}` makes it with the files of its backup of that moment ({what}), and what was \
                     written later is lost"
                );
                if self.all.len() > 1 {
                    text += ". `status.backups` names older ones";
                }
                if empty {
                    text += ". After `create-empty` nothing is put over the new disk any more: then the backup can \
                             only come back as ";
                    text += &new;
                }
            } else {
                text = format!(
                    ". There is a backup of {t} ({what}), and its last trial failed: {}. What there is of it can come \
                     back as {new}",
                    b.failed
                );
            }
        }
        l.extend(empty.then(|| "create-empty".to_owned()));
        (l, text)
    }
}
/// Adds to what follows for the disk. The disk comes first, whatever is written about its backups.
pub fn next(s: &Subject, seen: &Seen, n: &mut Next) {
    if !seen.text.is_empty() || n.status.get("backup").is_some() {
        set(&mut n.status, "backup", seen.text.as_str().into());
    }
    if !seen.proof.is_empty() || n.status.get("backupTest").is_some() {
        set(&mut n.status, "backupTest", seen.proof.as_str().into());
    }
    if !seen.all.is_empty() || n.status.get("backups").is_some() {
        let all = seen.all.iter().map(|t| t.as_str().into()).collect();
        set(&mut n.status, "backups", Value::List(all));
    }
    let new = rule(&s.object);
    if !matches!(n.step, Step::Settled { .. }) {
        return;
    }
    if s.operation.as_deref() == Some(HAND_OUT) {
        n.step = call(HAND_OUT, Effect::Change, Loss::Nothing, Value::Null);
        return;
    }
    if new == seen.rule {
        return;
    }
    let less = seen.some && new.is_some_and(|r| r.1 < seen.keep);
    let loss = if less { Loss::Named("older backups".into()) } else { Loss::Nothing };
    n.step = call(STEP, Effect::Change, loss, Value::Null);
}
fn of(v: &View, volume: &Id) -> Vec<HistoryRow> {
    v.rows::<HistoryRow>(&format!("{volume}/"))
}
/// The one that goes on.
pub fn current(v: &View, volume: &Id) -> Option<HistoryRow> {
    of(v, volume).into_iter().max_by_key(|h| h.number)
}
/// Why `backup` cannot be done as it is written.
pub fn wrong(v: &View, o: &Object) -> Vec<(&'static str, String)> {
    if o.spec.get("backup").is_none_or(|b| *b == Value::Null) {
        return vec![];
    }
    if crate::builtin::volume::shared(&o.spec).is_some() {
        return vec![("spec.backup", "is not for `mode: shared`: make them on the server".into())];
    }
    let mut out = vec![];
    if let Some((every, keep)) = rule(o) {
        match () {
            () if every < HOUR => out.push(("spec.backup.every", "is less than 1h".into())),
            () if keep < every => out.push(("spec.backup.keep", "is less than `every`".into())),
            () if keep / every > MOST => out.push((
                "spec.backup.keep",
                format!("makes {} backups at a time, and {MOST} are the most", keep / every),
            )),
            () => {}
        }
    }
    let to = backup::last(v).0.map(|b| b.to);
    if v.format() < SINCE {
        // `words::refused` has said it already, and nothing else can be done before.
    } else if !to.as_deref().is_some_and(is_bucket) {
        let why = match to {
            None => "needs a place first. On each member: `kermanich backup setup --to s3://…`",
            Some(_) => {
                "needs a bucket, and the backups of this installation go into a folder. On each member: \
                        `kermanich backup setup --to s3://…`"
            }
        };
        out.push(("spec.backup", why.into()));
    } else {
        out.extend(unable(v).map(|why| ("spec.backup", why)));
    }
    out
}
fn is_bucket(to: &str) -> bool {
    to.starts_with("s3://")
}
fn can(n: &NodeRow) -> bool {
    n.hello.features.iter().any(|f| f == BACKS_UP)
}
fn full_name(v: &View, o: &Object) -> String {
    format!("{}/{}", v.path(&o.namespace).trim_end_matches('/'), o.label())
}
/// The volume shall have backups by this rule from now on, or no new ones. What is there stays.
pub fn set_rule(v: &View, tx: &mut Tx, o: &Object) {
    let old = current(v, &o.id);
    match rule(o) {
        Some((every, keep)) => {
            let h = old
                .unwrap_or_else(|| HistoryRow::new(&o.id, made(v, &o.namespace), full_name(v, o), 1, keep));
            tx.put(HistoryRow { every: Some(every), keep, name: full_name(v, o), ..h });
        }
        None => {
            if let Some(h) = old {
                tx.put(HistoryRow { every: None, ..h });
            }
        }
    }
}
/// After a full restore an old installation can still be alive somewhere, with the same login. So from now on this one
/// writes elsewhere, and what was there stays readable. Nothing that the rows say about the place counts any more: it is
/// from the moment of the backup, and much can have happened after that.
pub fn renew(v: &View, tx: &mut Tx, from: &BackupView) {
    for h in v.rows::<HistoryRow>("") {
        // The volume can have come back meanwhile and gone again. So its time to keep begins anew.
        let gone = h.gone.map(|_| tx.now);
        if !h.closed {
            tx.put(HistoryRow { gone, ..h.after() });
        }
        let known = !h.place.is_empty();
        tx.put(HistoryRow {
            closed: true,
            gone,
            days: 0,
            every: None,
            run: None,
            chore: None,
            testing: None,
            ended: false,
            over: false,
            restored: true,
            guessed: h.guessed || !known,
            place: if known { h.place.clone() } else { from.to.clone() },
            known_since: from.time,
            looked_at: 0,
            ..h
        });
    }
}

/// A person has signed that the passwords may leave the installation.
pub fn hand_out(v: &View, tx: &mut Tx, o: &Object) {
    for h in of(v, &o.id).into_iter().filter(|h| h.key_made) {
        tx.put(HistoryRow { open_until: tx.now + OPEN_MS, open_to: None, ..h });
    }
}
/// After a restore the new machine often has the name of the dead one.
fn this_machine(v: &View, name: &str) -> Result<Id, Fault> {
    let me = v.rows::<MachineRow>("").into_iter().find(|m| m.name == name && m.dead.is_none());
    Ok(me.ok_or_else(|| Fault::new("NotFound", format!("there is no machine {name}")))?.node)
}
fn handed(
    v: &View,
    tx: &mut Tx,
    (namespace, label): (&str, &str),
    member: &str,
) -> Result<Vec<HandedKey>, Fault> {
    let o = v.namespace_at(namespace).and_then(|n| v.named(&n.id, label));
    let o = o.ok_or_else(|| Fault::new("NotFound", format!("there is no {label} in {namespace}")))?;
    let node = this_machine(v, member)?;
    let all: Vec<HistoryRow> = of(v, &o.id).into_iter().filter(|h| h.key_made).collect();
    if all.is_empty() {
        return Err(Fault::new("NotFound", format!("{label} has no backups")));
    }
    if all.iter().any(|h| h.open_until <= tx.now) {
        return Err(Fault::new(
            "NeedsSignature",
            "nobody has signed that the password may leave the installation",
        ));
    }
    tx.audit(Some(&o), "the password of its backups is given out", Value::map([("member", member.into())]));
    let mut out = vec![];
    for h in all {
        out.push(HandedKey { volume: h.volume.clone(), number: h.number, key: h.key.clone() });
        if h.open_to.as_ref() != Some(&node) {
            tx.put(HistoryRow { open_to: Some(node.clone()), ..h });
        }
    }
    Ok(out)
}
/// The volumes with backups in this place, in words for people. Whoever forgets the login for it cannot bring them back
/// any more.
pub fn there(v: &View, place: &str) -> Vec<String> {
    let rows = v.rows::<HistoryRow>("");
    let its = rows.iter().filter(|h| h.place == place && h.backups.iter().any(|b| b.seen));
    its.map(|h| h.name.clone()).collect::<BTreeSet<_>>().into_iter().collect()
}
/// What the courier may give out for them.
pub fn placed(v: &View) -> (Vec<PlacedCopy>, Vec<PlacedBackup>) {
    let (mut keys, mut rights) = (vec![], vec![]);
    for h in v.rows::<HistoryRow>("") {
        let nodes: BTreeSet<&Id> =
            h.run.iter().map(|r| &r.node).chain(h.chore.iter().map(|c| &c.node)).collect();
        let nodes = nodes.into_iter().chain(h.testing.iter().map(|t| &t.node)).chain(&h.open_to);
        let nodes = nodes.collect::<BTreeSet<_>>();
        keys.extend(nodes.into_iter().map(|node| PlacedCopy {
            copy: h.key.secret.clone(),
            node: node.clone(),
            secrets: vec![h.key.clone()],
            identity: None,
            audiences: vec![],
            workload: String::new(),
        }));
        rights.extend(h.run.iter().map(|r| PlacedBackup {
            node: r.node.clone(),
            volume: h.volume.clone(),
            number: h.number,
            rights: Rights::Backup,
            place: h.place.clone(),
        }));
        rights.extend(h.testing.iter().map(|t| PlacedBackup {
            node: t.node.clone(),
            volume: h.volume.clone(),
            number: h.number,
            rights: Rights::Read,
            place: h.place.clone(),
        }));
    }
    for r in v.rows::<VolumeRow>("") {
        let Some(b) = r.want.backup() else { continue };
        keys.push(PlacedCopy {
            copy: b.key.secret.clone(),
            node: r.node.clone(),
            secrets: vec![b.key.clone()],
            identity: None,
            audiences: vec![],
            workload: String::new(),
        });
        let (node, volume, number) = (r.node.clone(), b.volume.clone(), b.number);
        let its = of(v, &volume).into_iter().find(|h| h.number == number);
        let place = its.map(|h| h.place).unwrap_or_default();
        rights.push(PlacedBackup { node, volume, number, rights: Rights::Read, place });
    }
    (keys, rights)
}
/// The answer that begins a lost disk with its own backup. With `@` and the moment of it: a person decides about one that
/// they have seen, and never gets an older one without a word.
pub const BACK: &str = "from-backup";
/// The answer that a person means. `None`: that is not possible.
pub fn chosen(v: &View, volume: &Id, answers: &[String], choice: &str) -> Option<String> {
    if answers.iter().any(|a| a == choice) {
        return Some(choice.into());
    }
    let offered = answers.iter().find(|a| moment_of(a).is_some())?;
    if choice == BACK {
        return Some(offered.clone());
    }
    // Another one than the newest.
    let at = moment_of(choice)?;
    own(v, volume, at).ok().map(|_| format!("{BACK}@{}", moment(at * 1000)))
}
/// In seconds, of an answer with `BACK`.
pub fn moment_of(answer: &str) -> Option<u64> {
    let at = answer.strip_prefix(BACK)?.strip_prefix('@')?;
    u64::try_from(at.parse::<jiff::Timestamp>().ok()?.as_second()).ok()
}
/// The backup of this very volume of a moment in seconds, and the room that it needs.
pub fn own(v: &View, volume: &Id, at: u64) -> Result<(BackupSource, u64), String> {
    let all = of(v, volume);
    let mut its = all.iter().flat_map(|h| h.offered().map(move |b| (h, b)));
    let one = its.find(|(_, b)| b.at / 1000 == at);
    one.map(|(h, b)| source(h, b))
        .ok_or_else(|| format!("its backup of {} is not there any more", moment(at * 1000)))
}
fn source(h: &HistoryRow, b: &Kept) -> (BackupSource, u64) {
    let (volume, number, key) = (h.volume.clone(), h.number, h.key.clone());
    // ext4 has room for one file in 16 KiB, whatever is in it.
    let needs = b.bytes.max(b.files * (16 << 10));
    let room = if b.disk > 0 { needs.min(b.disk) } else { needs };
    (BackupSource { volume, number, snapshot: b.id.clone(), key, files: b.files }, room)
}
/// The backup of this moment, in seconds, of a volume in this namespace, and how much room its files need at most.
/// The volume can be gone. The name of the namespace alone opens nothing: others may have made it again since.
pub fn find(
    v: &View,
    namespace: &Id,
    path: &str,
    label: &str,
    at: u64,
) -> Result<(BackupSource, u64), String> {
    let end = format!("/{label}");
    let me = v.namespace(namespace).map(|n| (n.id, n.made_at));
    let its = |h: &HistoryRow| h.name.ends_with(&end) && me.as_ref().is_some_and(|me| h.is_of(me));
    let mut all: Vec<(Kept, HistoryRow)> = vec![];
    for h in v.rows::<HistoryRow>("").into_iter().filter(its) {
        all.extend(h.offered().map(|b| (b.clone(), h.clone())));
    }
    all.sort_by_key(|b| std::cmp::Reverse(b.0.at));
    if let Some((b, h)) = all.iter().find(|b| b.0.at / 1000 == at) {
        return Ok(source(h, b));
    }
    let newest: Vec<String> = all.iter().take(5).map(|b| moment(b.0.at)).collect();
    Err(match newest.is_empty() {
        true if orphans(v, path).iter().any(|h| h.name.ends_with(&end)) => format!(
            "{label} has no backups. There are some of an earlier namespace {path}, which was deleted. If they are \
             yours, an owner of the installation can give them to this one, once it is there: kermanich backup adopt {path}"
        ),
        true => format!("{label} has no backups"),
        false => {
            format!("{label} has no backup of {}. The newest are {}", moment(at * 1000), newest.join(", "))
        }
    })
}
/// A namespace, and when it was made.
fn made<'a>(v: &View, namespace: &'a Id) -> (&'a Id, u64) {
    (namespace, v.namespace(namespace).map_or(0, |n| n.made_at))
}
/// Histories of a namespace that had this name and is gone, or on its way out while another one has the name. Not those
/// that were given to somebody who is still there.
fn orphans(v: &View, path: &str) -> Vec<HistoryRow> {
    let start = format!("{}/", path.trim_end_matches('/'));
    let lives = |id: &Id, made: u64| v.namespace(id).is_some_and(|n| n.made_at == made && !n.leaving);
    let its = |h: &HistoryRow| {
        // Those of a namespace below it are not its own.
        h.name.strip_prefix(&start).is_some_and(|l| l.matches('/').count() == 1)
            && h.backups.iter().any(|b| b.seen)
            && !lives(&h.key.namespace, h.space)
            && !h.heir.as_ref().is_some_and(|(id, made)| lives(id, *made))
    };
    v.rows::<HistoryRow>("").into_iter().filter(its).collect()
}
/// What there is to give, and the rows. It opens the files of one team for another, so a person sees all of it first.
type Left = (Vec<HistoryRow>, Vec<PastRow>);
fn adoption(v: &View, path: &str, old: Option<&Id>) -> Result<(Adoption, Left), Fault> {
    let to = v.namespace_at(path).filter(|n| !n.leaving);
    let to = to.ok_or_else(|| Fault::new("NotFound", format!("there is no namespace {path}")))?;
    let mut all: BTreeMap<(Id, u64), Left> = BTreeMap::new();
    for h in orphans(v, path) {
        all.entry((h.key.namespace.clone(), h.space)).or_default().0.push(h);
    }
    for d in crate::past::orphans(v, path) {
        all.entry((d.namespace.clone(), d.space)).or_default().1.push(d);
    }
    let gone = |(rows, dbs): &Left| {
        rows.iter().map(|h| h.space_gone).chain(dbs.iter().map(|d| d.space_gone)).min().unwrap_or(0)
    };
    let when = |l: &Left| Some(gone(l)).filter(|t| *t > 0).map_or("not yet".into(), moment);
    let choices: Vec<String> =
        all.iter().map(|((id, _), rows)| format!("{id}, deleted {}", when(rows))).collect();
    all.retain(|(id, _), _| old.is_none_or(|o| o == id));
    let ((from, _), left) = match (all.len(), all.pop_last()) {
        (0 | 1, Some(x)) => x,
        (_, None) => {
            return Err(Fault::new("NotFound", format!("no such earlier namespace {path} has left backups")));
        }
        // The same ID more than once: the last one is meant.
        (_, Some(x)) if old.is_some() => x,
        _ => {
            let text = format!("several earlier namespaces {path} have left backups: {}", choices.join("; "));
            return Err(Fault::new("WhichOne", text).fix("name one of them with --old <ID>"));
        }
    };
    let (rows, dbs) = &left;
    let kept = || rows.iter().flat_map(|h| &h.backups).filter(|b| b.seen);
    let mut newest: BTreeMap<&Id, &Kept> = BTreeMap::new();
    for (h, b) in rows.iter().flat_map(|h| h.backups.iter().filter(|b| b.seen).map(move |b| (h, b))) {
        let n = newest.entry(&h.volume).or_insert(b);
        if b.at > n.at {
            *n = b;
        }
    }
    let source = v.row::<SourceRow>(to.target.as_str());
    let a = Adoption {
        namespace: path.into(),
        old: from,
        made: rows.iter().map(|h| h.space_since).chain(dbs.iter().map(|d| d.space_since)).max().unwrap_or(0),
        deleted: gone(&left),
        new_made: to.since,
        volumes: rows.iter().map(|h| h.name.clone()).collect::<BTreeSet<_>>().into_iter().collect(),
        databases: dbs.iter().map(|d| format!("{} ({}, {})", d.name, d.id, d.reach())).collect(),
        backups: kept().count() as u64,
        bytes: newest.values().map(|b| b.bytes).sum(),
        oldest: kept().map(|b| b.at).min().unwrap_or(0),
        newest: kept().map(|b| b.at).max().unwrap_or(0),
        readers: people::who_may(v, Role::Developer, path),
        files: source.map(|s| format!("{} {}", s.repository, s.folder).trim().to_owned()).unwrap_or_default(),
        new: to.id,
    };
    Ok((a, left))
}
fn adopt(
    v: &View,
    tx: &mut Tx,
    path: &str,
    old: Option<&Id>,
    reason: &str,
    seen: Option<&Adoption>,
) -> Result<Adoption, Fault> {
    if reason.trim().is_empty() {
        return Err(Fault::new("NoReason", "say why these backups belong to it"));
    }
    let (a, (rows, dbs)) = adoption(v, path, old)?;
    let Some(seen) = seen else { return Ok(a) };
    if *seen != a {
        return Err(Fault::new("PlanChanged", "this is not what you have seen, so nothing was given")
            .fix("the same command once more"));
    }
    let known = |t: u64| if t == 0 { "not known".into() } else { moment(t).into() };
    let list = |l: &[String]| Value::List(l.iter().map(|t| t.as_str().into()).collect());
    let detail = [
        ("namespace", path.into()),
        ("old", a.old.as_str().into()),
        ("made", known(a.made)),
        ("deleted", known(a.deleted)),
        ("new", a.new.as_str().into()),
        ("volumes", list(&a.volumes)),
        ("databases", list(&a.databases)),
        ("backups", Value::Int(a.backups as i64)),
        ("bytes", Value::Int(a.bytes as i64)),
        ("oldest", known(a.oldest)),
        ("newest", known(a.newest)),
        ("readers", list(&a.readers)),
        ("files", a.files.as_str().into()),
        ("reason", reason.into()),
    ];
    tx.audit(None, "backups of an earlier namespace given to it", Value::map(detail));
    let to = v.namespace(&a.new).map_or(0, |n| n.made_at);
    for h in rows {
        tx.put(HistoryRow { heir: Some((a.new.clone(), to)), ..h });
    }
    for d in dbs {
        tx.put(PastRow { heir: Some((a.new.clone(), to)), ..d });
    }
    Ok(a)
}
/// As a person writes it in `from`.
fn moment(ms: u64) -> String {
    rfc3339(ms / 1000 * 1000)
}
/// Why not every machine can make backups of volumes and bring them back.
pub fn unable(v: &View) -> Option<String> {
    let l: Vec<String> =
        v.rows::<NodeRow>("").into_iter().filter(|n| !can(n)).map(|n| n.hello.name).collect();
    let all = l.join(", ");
    (!l.is_empty()).then(|| {
        format!(
            "these machines know no backups of volumes: {all}. Their agent is too old, or restic is missing"
        )
    })
}
/// Is a new disk being made from one of its backups?
fn is_read(v: &View, h: &HistoryRow) -> bool {
    let its = |b: &BackupSource| b.volume == h.volume && b.number == h.number;
    v.rows::<VolumeRow>("").iter().any(|r| r.want.backup().is_some_and(its))
}
/// The runs of one machine.
pub fn orders(v: &View, node: &Id) -> Vec<BackupOrder> {
    let all = v.rows::<HistoryRow>("");
    let mine = all.into_iter().filter_map(|h| {
        if let Some(t) = h.testing.filter(|t| t.node == *node) {
            return Some(if t.stop {
                BackupOrder::Stop { run: t.id }
            } else {
                BackupOrder::Test { run: t.id }
            });
        }
        let r = h.run.filter(|r| r.node == *node)?;
        Some(match r.stop {
            true => BackupOrder::Stop { run: r.id },
            false => {
                let (volume, number, key) = (h.volume, h.number, h.key);
                let at = moment(r.since);
                BackupOrder::Make { run: r.id, volume, number, key, whole: r.whole, at, test: r.test }
            }
        })
    });
    mine.collect()
}
/// A machine says how a backup ended. One that nobody waits for changes nothing.
pub fn said(v: &View, tx: &mut Tx, node: &Id, s: &BackupSaid) {
    let its = |h: &HistoryRow| h.run.as_ref().is_some_and(|r| r.id == s.run && r.node == *node);
    if let Some(mut h) = v.rows::<HistoryRow>("").into_iter().find(its) {
        let disk = v.object(&h.volume).map_or(0, |o| crate::builtin::volume::bytes(&o));
        h.end(tx.now, disk, s.end.clone());
        tx.put(h);
    }
}
pub fn moves(v: &View, tx: &mut Tx, node: &Id, run: &Id, m: &Moves) {
    let its = |h: &HistoryRow| {
        h.run.as_ref().is_some_and(|r| r.id == *run && r.node == *node)
            || h.testing.as_ref().is_some_and(|t| t.id == *run && t.node == *node)
    };
    if let Some(mut h) = v.rows::<HistoryRow>("").into_iter().find(its) {
        h.moves = Some((run.clone(), m.clone()));
        tx.put(h);
    }
}
pub fn tested(v: &View, tx: &mut Tx, node: &Id, s: &BackupTested) {
    let its = |h: &HistoryRow| h.testing.as_ref().is_some_and(|t| t.id == s.run && t.node == *node);
    if let Some(mut h) = v.rows::<HistoryRow>("").into_iter().find(its) {
        h.end_test(tx.now, s.took_ms, &s.end);
        tx.put(h);
    }
}

pub async fn run(c: Context) {
    let mut told: BTreeMap<Id, Seen> = BTreeMap::new();
    loop {
        sleep_ms(LOOK_MS).await;
        // The controller of the volume writes it into the status, and looks by itself only once an hour.
        let v = c.db.view();
        let volumes: BTreeSet<Id> = v.rows::<HistoryRow>("").into_iter().map(|h| h.volume).collect();
        told.retain(|id, _| volumes.contains(id));
        for id in volumes {
            let seen = look(&v, &id);
            if told.get(&id) != Some(&seen) {
                let _ = c.nodes.wake.send(id.clone());
                told.insert(id, seen);
            }
        }
        let now = c.db.world.now();
        // A connection can stay open for a long time after its machine has lost its power.
        let speaks = |id: &Id| c.nodes.last_pulse(id).is_some_and(|at| at + MINUTE > now);
        let here = c.nodes.each(|id, _| id.clone()).into_iter().filter(speaks).collect();
        step(&c, &here).await;
    }
}
/// `here`: the machines that speak to us now.
pub(crate) async fn step(c: &Context, here: &BTreeSet<Id>) {
    let v = c.db.view();
    if v.format() < SINCE || backup::held(&v).is_some() || passwords(c, &v).await {
        return;
    }
    let mut tx = c.db.tx("core");
    decide(&v, &mut tx, here);
    if !tx.is_empty() {
        // Whoever was faster changed one of them, and the next look sees it.
        let _ = c.db.commit(tx).await;
    }
}
/// Makes those that are missing, and destroys those that open nothing any more. The row is there before the password
/// and after it, so none is ever left behind without a name.
async fn passwords(c: &Context, v: &View) -> bool {
    let mut tx = c.db.tx("core");
    for h in v
        .rows::<HistoryRow>("")
        .into_iter()
        .filter(|h| !h.key_made && !h.closed && !h.over && h.gone.is_none())
    {
        let keys = vec![("password".into(), Recipe::Password(43))];
        if c.courier.ask(Request::Generate { what: h.key.clone(), keys }).await.is_ok() {
            tx.put(HistoryRow { key_made: true, ..h });
        }
    }
    // The restored store does not know of a password. OpenBao can have it all the same: it was saved a moment later.
    for h in v.rows::<HistoryRow>("").into_iter().filter(|h| h.restored && !h.key_made && !h.over) {
        match c.courier.ask(Request::Exists { what: h.key.clone() }).await {
            Ok(Reply::Exists(true)) => tx.put(HistoryRow { key_made: true, ..h }),
            Ok(Reply::Exists(false)) => tx.put(HistoryRow { restored: false, ..h }),
            _ => {}
        }
    }
    for h in v.rows::<HistoryRow>("").into_iter().filter(|h| h.over) {
        let permit = format!("the last backup of {} is gone", h.name);
        let forget = Request::Forget { what: vec![h.key.clone()], permit };
        if !h.key_made || c.courier.ask(forget).await.is_ok() {
            tx.drop_row(h);
        }
    }
    !tx.is_empty() && c.db.commit(tx).await.is_ok()
}
/// Everything that follows now, without doing any of it.
fn decide(v: &View, tx: &mut Tx, here: &BTreeSet<Id>) {
    let now = tx.now;
    crate::past::note(v, tx);
    let last = backup::last(v).0;
    let rows = v.rows::<HistoryRow>("");
    let works =
        |h: &HistoryRow| [h.run.as_ref().map(|r| r.node.clone()), h.testing.as_ref().map(|t| t.node.clone())];
    let mut busy: BTreeSet<Id> = rows.iter().flat_map(works).flatten().collect();
    let mut due: Vec<(u64, usize, Id)> = vec![];
    let mut all: Vec<(HistoryRow, HistoryRow)> = vec![];
    for old in rows {
        let mut h = old.clone();
        let o = v.object(&h.volume);
        let disk = v.row::<VolumeRow>(h.volume.as_str());
        let retiring = o.as_ref().is_none_or(|o| o.state == State::Retiring);
        // Deleted, and it may still come back until the disk is destroyed.
        if h.gone.is_none() {
            h.days = 0;
        }
        h.gone = retiring.then(|| h.gone.unwrap_or(now));
        match v.namespace(&h.key.namespace).filter(|n| n.made_at == h.space) {
            Some(n) => (h.space_since, h.space_gone) = (n.since, 0),
            None if h.space_gone == 0 => h.space_gone = now,
            None => {}
        }
        // This row was written before the backup, so its password is in there.
        if h.place.is_empty()
            && h.key_made
            && let Some(b) = last.as_ref().filter(|b| is_bucket(&b.to) && b.revision >= h.rev)
        {
            h.place.clone_from(&b.to);
            h.known_since = b.time;
        }
        if let Some(r) = h.run.as_mut() {
            let stays = !retiring && disk.as_ref().is_some_and(|d| d.node == r.node);
            r.stop |= !stays;
            if !r.stop && here.contains(&r.node) && r.until < now + RUN_MS / 2 {
                r.until = now + RUN_MS;
            } else if r.until <= now {
                let why = if !r.stop {
                    "its machine did not answer any more"
                } else {
                    "the volume is not on that machine any more"
                };
                h.end(now, 0, Err(why.into()));
            }
        }
        if h.open_until > 0 && h.open_until <= now {
            (h.open_until, h.open_to) = (0, None);
        }
        if let Some(t) = h.testing.as_mut() {
            t.stop |= retiring || disk.as_ref().is_none_or(|d| d.node != t.node);
            if !t.stop && here.contains(&t.node) && t.until < now + RUN_MS / 2 {
                t.until = now + RUN_MS;
            } else if t.until <= now {
                let why = if t.stop {
                    "the volume went away from that machine"
                } else {
                    "its machine did not answer any more"
                };
                h.end_test(now, 0, &TestEnd::NotTried(why.into()));
            }
        }
        if let Some(c) = h.chore.take_if(|c| c.until <= now) {
            h.failed(now, &c.what, "the member that leads did not end its work there in time".into());
        }
        let to = last.as_ref().map(|b| &b.to);
        let elsewhere = !h.place.is_empty() && to.is_some_and(|to| *to != h.place);
        let moves =
            elsewhere && !h.closed && !retiring && h.every.is_some() && to.is_some_and(|t| is_bucket(t));
        h.left = if !moves {
            0
        } else if h.left == 0 {
            now
        } else {
            h.left
        };
        // Its volume came back after all, so it needs a new repository.
        if h.ended && !h.is_done_with(now) {
            (h.ended, h.begun) = (false, false);
        }
        let wants = h.begun && !h.closed && !retiring && h.run.is_none() && !tidies(&h);
        if moves && now - h.left >= MOVE_MS && h.run.is_none() && h.chore.is_none() {
            // Nobody takes anything away in the old one, so this one stays, and so does its password.
            tx.put(h.after());
            (h.closed, h.every, h.left) = (true, None, 0);
        } else if wants
            && last.as_ref().is_some_and(|b| b.to == h.place)
            && let Some(at) = h.next().filter(|at| *at <= now)
            && let Some(node) = disk.as_ref().and_then(|d| ready(v, d, here))
        {
            due.push((at, all.len(), node));
        }
        all.push((old, h));
    }
    // The one that has waited longest comes first.
    due.sort_by_key(|d| d.0);
    for (_, i, node) in due {
        if busy.insert(node.clone()) {
            let h = &mut all[i].1;
            let whole = now.saturating_sub(h.whole_at) >= WHOLE_MS;
            let test = h.wants_test(now).then(Id::fresh);
            h.run = Some(Run {
                id: Id::fresh(),
                node,
                since: now,
                until: now + RUN_MS,
                whole,
                stop: false,
                test,
            });
        }
    }
    for (old, mut h) in all {
        // `ended`: a member has looked into the place after the last word of this row, and nothing was there. An empty
        // list here is no such knowledge, and neither is another place. A password that stays costs nothing.
        let never = !h.key_made && !h.restored;
        h.over = h.is_done_with(now) && h.chore.is_none() && (h.ended || never);
        if h != old {
            tx.put(h);
        }
    }
}
fn tidies(h: &HistoryRow) -> bool {
    h.chore.as_ref().is_some_and(|c| c.what != ChoreKind::Look)
}
/// Those that may take many hours.
fn tidies_with(what: &ChoreKind) -> bool {
    matches!(what, ChoreKind::Tidy { .. } | ChoreKind::Check { .. } | ChoreKind::End)
}
/// The machine that can make a backup of this disk now.
fn ready(v: &View, d: &VolumeRow, here: &BTreeSet<Id>) -> Option<Id> {
    let wanted = !matches!(
        d.want,
        VolumeWant::Trashed | VolumeWant::Destroyed | VolumeWant::Released | VolumeWant::ImageGone { .. }
    );
    let open = d.state.as_ref().is_some_and(|s| s.1 == VolumeIs::Ready);
    let m = v.row::<MachineRow>(d.node.as_str())?;
    let able = v.row::<NodeRow>(d.node.as_str()).is_some_and(|n| can(&n));
    (wanted && open && able && here.contains(&d.node) && !m.gone() && m.battery.is_none())
        .then(|| d.node.clone())
}

/// `None`: not about this.
pub async fn answer(c: &Context, who: &str, q: &ClusterRequest) -> Option<Result<ClusterReply, Fault>> {
    let r = match q {
        ClusterRequest::BackupChore { .. }
        | ClusterRequest::BackupChoreDone(_)
        | ClusterRequest::BackupKeys { .. }
        | ClusterRequest::BackupsIn { .. }
            if who != "root" =>
        {
            Err(Fault::new("NotAllowed", "only root on a member does this"))
        }
        ClusterRequest::BackupsIn { place } => Ok(ClusterReply::BackupsIn(there(&c.db.view(), place))),
        ClusterRequest::BackupChore { member, before } => {
            chore(c, member, before).await.map(ClusterReply::BackupChore)
        }
        ClusterRequest::BackupChoreDone(d) => backup::write(&c.db, who, |v, tx| {
            done(v, tx, d);
            Ok(())
        })
        .await
        .map(|()| ClusterReply::Noted),
        ClusterRequest::BackupKeys { namespace, label, member } => {
            let mut out = vec![];
            let r = backup::write(&c.db, who, |v, tx| {
                out = handed(v, tx, (namespace, label), member)?;
                Ok(())
            });
            r.await.map(|()| ClusterReply::BackupKeys(out))
        }
        ClusterRequest::CheckBackups { namespace, label } => backup::write(&c.db, who, |v, tx| {
            let o = v.namespace_at(namespace).and_then(|n| v.named(&n.id, label));
            let h = o.as_ref().and_then(|o| current(v, &o.id)).filter(|h| !h.backups.is_empty());
            let h = h.ok_or_else(|| Fault::new("NotFound", format!("{label} has no backups")))?;
            tx.audit(
                o.as_ref(),
                "all of its backups are read",
                Value::map([("volume", h.name.as_str().into())]),
            );
            tx.put(HistoryRow { check_all: true, ..h });
            Ok(())
        })
        .await
        .map(|()| ClusterReply::Noted),
        ClusterRequest::AdoptBackups { namespace, old, reason, seen } => {
            let mut out = None;
            let r = backup::write(&c.db, who, |v, tx| {
                out = Some(adopt(v, tx, namespace, old.as_ref(), reason, seen.as_ref())?);
                Ok(())
            });
            r.await.map(|()| ClusterReply::Adoption(Box::new(out.expect("it was made"))))
        }
        _ => return None,
    };
    Some(r)
}
async fn chore(c: &Context, member: &str, before: &str) -> Result<Option<Chore>, Fault> {
    let mut out = None;
    backup::write(&c.db, "root", |v, tx| {
        out = None;
        if v.format() < SINCE || backup::held(v).is_some() {
            return Ok(());
        }
        let node = this_machine(v, member)?;
        let last = backup::last(v).0;
        for mut h in v.rows::<HistoryRow>("") {
            let next = current(v, &h.volume).filter(|n| n.number > h.number);
            let Some(what) = what(&h, tx.now, (last.as_ref(), before), next.as_ref(), is_read(v, &h)) else {
                continue;
            };
            if let ChoreKind::Tidy { snapshots } = &what {
                let l: Vec<Value> = snapshots.iter().map(|s| Value::text(&s[..8])).collect();
                let detail = [("volume", h.name.as_str().into()), ("backups", Value::List(l))];
                tx.audit(None, "old backups go", Value::map(detail));
            }
            let (volume, number, key) = (h.volume.clone(), h.number, h.key.clone());
            let (id, since) = (Some(Id::fresh()), h.known_since);
            let read = if what == ChoreKind::Look { h.unknown(tx.now) } else { BTreeSet::new() };
            let (at, place) = (node.clone(), h.place.clone());
            let chore = Chore { volume, number, key, node: at, what: what.clone(), read, id, since, place };
            let (id, read) = (chore.id.clone(), chore.read.clone());
            out = Some(chore);
            let long = if tidies_with(&what) { TIDYING_MS } else { CHORE_MS };
            h.chore = Some(Doing { id, read, node: node.clone(), since: tx.now, until: tx.now + long, what });
            tx.put(h);
            break;
        }
        Ok(())
    })
    .await?;
    Ok(out)
}
fn what(
    h: &HistoryRow,
    now: u64,
    // Where the last backup of the installation is, and the place from before, which this member may only read.
    (last, before): (Option<&BackupView>, &str),
    next: Option<&HistoryRow>,
    read: bool,
) -> Option<ChoreKind> {
    // Another login than the one for that place would only fail there.
    let only_read = h.place == before;
    if !is_bucket(&h.place)
        || h.taken
        || h.chore.is_some()
        || !only_read && last.is_none_or(|b| b.to != h.place)
    {
        return None;
    }
    let ends = h.closed || h.gone.is_some();
    if !h.begun && !ends && !only_read {
        // The member asks until there is nothing more to do.
        let soon = !h.trouble.is_empty() && now.saturating_sub(h.looked_at) < BEGIN_AGAIN_MS;
        return (!soon).then_some(ChoreKind::Begin);
    }
    // After a failure not at once again.
    let pause = if h.trouble.is_empty() { DAY } else { HOUR };
    let new = h.trouble.is_empty() && h.backups.iter().any(|b| !b.seen && !b.lost);
    if new || now.saturating_sub(h.looked_at) >= pause {
        return Some(ChoreKind::Look);
    }
    if !h.trouble.is_empty() || !h.is_quiet(now) {
        return None;
    }
    if !h.unknown(now).is_empty() {
        return Some(ChoreKind::Look);
    }
    // The installation from before may be alive and write there.
    if only_read {
        return None;
    }
    // restic reads which files there are, and then the backups. One that is added in between looks broken.
    if let Some(part) = h.check(now).filter(|_| h.gone.is_none() && !h.closed) {
        let known = h.backups.iter().filter(|b| b.seen && !b.lost).map(|b| (b.id.clone(), b.at)).collect();
        return Some(ChoreKind::Check { part, known });
    }
    if h.is_done_with(now) {
        return (!h.ended && !read && !h.guessed).then_some(ChoreKind::End);
    }
    let snapshots = h.may_go(now, next);
    let due = now.saturating_sub(h.tidied_at) >= TIDY_MS;
    let still = !read && h.testing.is_none();
    (due && still && !snapshots.is_empty()).then_some(ChoreKind::Tidy { snapshots })
}
fn done(v: &View, tx: &mut Tx, d: &ChoreDone) {
    let now = tx.now;
    let Some(mut h) = of(v, &d.volume).into_iter().find(|h| h.number == d.number) else { return };
    // One that came too late: somebody else may be at it now.
    let Some(c) = h.chore.take_if(|c| c.id == d.id) else { return };
    h.looked_at = now;
    match &d.there {
        // What was known stays as it is.
        Err(why) => {
            h.failed(now, &c.what, why.clone());
            // The installation was restored twice from the same moment. The other one may be alive and fill this one now,
            // so it is left alone. The next number is free, or the one after it.
            if d.taken && c.what == ChoreKind::Begin && !h.begun && !h.closed {
                tx.put(h.after());
                (h.taken, h.closed, h.every) = (true, true, None);
            }
        }
        Ok(there) => {
            h.trouble.clear();
            h.begun |= c.what == ChoreKind::Begin || !there.is_empty();
            h.restored = false;
            h.guessed &= there.is_empty();
            h.days += u64::from(c.what == ChoreKind::Look && h.gone.is_some());
            if let Some(b) = backup::last(v).0.filter(|b| b.to == h.place) {
                h.known_since = b.time;
            }
            // Once a day it asks again: perhaps only the network was at fault.
            if c.what == ChoreKind::Look && c.read.is_empty() {
                h.foreign.clear();
            }
            h.take_in(now, &c.read, &d.found);
            h.ended = c.what == ChoreKind::End && there.is_empty();
            if let ChoreKind::Tidy { snapshots } = &c.what {
                h.tidied_at = now;
                h.untidy.clear();
                h.backups.retain(|b| !snapshots.contains(&b.id) || there.contains(&b.id));
            }
            if let ChoreKind::Check { part, .. } = &c.what {
                (h.checked, h.check_at) = (now, now);
                h.check_all &= part != CHECK_ALL;
                h.unsound.clear();
            }
            // One that ended while the list was read can be missing in it, and is looked for again.
            let sure = h.last.as_ref().is_none_or(|l| l.ended < c.since);
            for b in &mut h.backups {
                b.seen = there.contains(&b.id);
                b.lost = !b.seen && (sure || b.lost);
            }
            h.backups.retain(|b| !b.lost || now.saturating_sub(b.at) <= h.keep);
            let strange = || there.iter().filter(|t| !h.backups.iter().any(|b| b.id == **t));
            let (n, unread) = (strange().count(), strange().filter(|t| !h.foreign.contains(*t)));
            (h.unread, h.strange) = (unread.take(MOST as usize).cloned().collect(), n as u32);
            h.foreign.retain(|t| there.contains(t));
        }
    }
    tx.put(h);
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 100 * DAY;
    /// One a day for 10 days. `ages` in days, the oldest first. All were found in the place.
    fn history(ages: &[u64]) -> HistoryRow {
        let id = Id::fresh();
        let mut h = HistoryRow::new(&id, (&id, 0), "uploads".into(), 1, 10 * DAY);
        (h.begun, h.every, h.looked_at, h.place) = (true, Some(DAY), NOW, "s3://example-backup/a".into());
        let one = |a: &u64| Kept {
            id: format!("{a:08}"),
            at: NOW - a * DAY,
            files: 9,
            bytes: 9,
            disk: 0,
            seen: true,
            lost: false,
        };
        h.backups = ages.iter().map(one).collect();
        h.check_at = NOW;
        h
    }
    /// The rest of a repository goes only when nobody can want it any more.
    #[test]
    fn a_repository_ends_after_its_last_backup() {
        let last = BackupView { to: "s3://example-backup/a".into(), ..BackupView::default() };
        let next = |h: &HistoryRow, read| what(h, NOW, (Some(&last), ""), None, read);
        let mut h = history(&[]);
        assert_eq!(next(&h, false), None, "its volume is there");
        h.gone = Some(NOW - 9 * DAY);
        assert_eq!(next(&h, false), None, "its volume can still come back");
        h.gone = Some(NOW - 11 * DAY);
        assert_eq!(next(&h, false), Some(ChoreKind::End));
        assert_eq!(next(&h, true), None, "somebody reads it");
        for no in [
            HistoryRow { strange: 1, ..h.clone() },
            HistoryRow { ended: true, ..h.clone() },
            HistoryRow { backups: history(&[1]).backups, ..h.clone() },
        ] {
            assert_ne!(next(&no, false), Some(ChoreKind::End), "{no:?}");
        }
        let closed = HistoryRow { closed: true, gone: None, ..h };
        assert_eq!(next(&closed, false), Some(ChoreKind::End));
    }
    /// After a restore the row may know less than the place has.
    #[test]
    fn an_empty_row_is_no_proof() {
        let last = BackupView { to: "s3://example-backup/a".into(), ..BackupView::default() };
        let next = |h: &HistoryRow| what(h, NOW, (Some(&last), ""), None, false);
        let old = HistoryRow { closed: true, begun: false, looked_at: 0, ..history(&[]) };
        assert_eq!(next(&old), Some(ChoreKind::Look), "somebody looks first, and makes nothing there");
        let looked = HistoryRow { looked_at: NOW, ..old.clone() };
        assert_eq!(next(&looked), Some(ChoreKind::End));
        assert_eq!(next(&HistoryRow { guessed: true, ..looked.clone() }), None, "perhaps it was elsewhere");
        for place in ["s3://example-backup/b", "/mnt/backup", ""] {
            assert_eq!(next(&HistoryRow { place: place.into(), ..old.clone() }), None);
        }
        let unread = BTreeSet::from(["00000001".to_owned()]);
        let more = HistoryRow { unread, strange: 1, ..looked };
        assert_eq!(next(&more), Some(ChoreKind::Look), "it asks what they are");
        assert_eq!(more.unknown(NOW).len(), 1);
    }
    #[test]
    fn those_that_are_lost_do_not_count_as_kept() {
        // Half of ten stay, so one of these six goes.
        let mut h = history(&[25, 24, 23, 22, 21, 0]);
        let first = BTreeSet::from(["00000025".to_owned()]);
        assert_eq!(h.may_go(NOW, None), first);
        h.backups.splice(5..5, history(&[15, 14, 13]).backups);
        assert_eq!(h.may_go(NOW, None).len(), 4, "(control)");
        h.backups[5..8].iter_mut().for_each(|b| (b.seen, b.lost) = (false, true));
        assert_eq!(h.may_go(NOW, None), first);
    }
    #[test]
    fn old_ones_go_only_when_nothing_is_in_doubt() {
        let good = history(&[25, 24, 23, 22, 21, 0]);
        let last = BackupView { to: good.place.clone(), ..BackupView::default() };
        let when = |h: &HistoryRow, read| {
            let w = what(h, NOW, (Some(&last), ""), None, read);
            matches!(w, Some(ChoreKind::Tidy { .. }))
        };
        let tidies = |h: &HistoryRow| when(h, false);
        assert!(tidies(&good));
        assert!(!when(&good, true), "a new disk is being made from one of them");
        let id = Id::fresh();
        let t = Testing { id: id.clone(), node: id, since: NOW, until: NOW + HOUR, of: NOW, stop: false };
        assert!(!tidies(&HistoryRow { testing: Some(t), ..good.clone() }), "one of them is being tested");
        assert!(!tidies(&HistoryRow { broken: true, ..good.clone() }));
        assert!(!tidies(&HistoryRow { unsound: "a pack is damaged".into(), ..good.clone() }));
        let mut h = good.clone();
        h.trouble = "the list ended half way".into();
        assert!(!tidies(&h));
        // A signature of the last backup may still be good.
        let ended = |ago| Try { at: NOW - HOUR, ended: NOW - ago, took_ms: 1, sent: 1, why: String::new() };
        h = HistoryRow { last: Some(ended(5 * MINUTE)), ..good.clone() };
        assert!(!tidies(&h));
        h.last = Some(ended(ECHO_MS));
        assert!(tidies(&h));
        h.run = Some(Run {
            id: Id::fresh(),
            node: Id::fresh(),
            since: NOW,
            until: NOW,
            whole: false,
            stop: false,
            test: None,
        });
        assert!(!tidies(&h));
    }
}
