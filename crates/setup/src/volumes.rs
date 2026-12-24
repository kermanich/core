//! What the member that leads does for the backups of volumes: it makes an empty repository, looks which backups are
//! there, and takes old ones away. `core/spec16-volume-backup.md`, sections 5 to 7. The core decides each step.
//!
//! A unit of its own, because taking old ones away can last for hours, and the backup of the control plane must not
//! wait for that.
use crate::{Done, backup, fault, member};
use kermanich_backup::Note;
use kermanich_gate::{
    Gate, Place, Trouble,
    motion::Watch,
    restic::{self, Restic, Unit, Work},
};
use kermanich_proto::{
    Fault,
    backup::{ChoreDone, ChoreKind, File, Found, Kind, Rights, is_hash},
    cluster::{ClusterReply, ClusterRequest},
    secrets::{Hidden, VersionRef},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Write as _,
    os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _},
    path::Path,
    process::Stdio,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::watch;

pub const UNIT: &str = "kermanich-volume-backups";
const AGENT: &str = "/usr/local/lib/kermanich/kermanich-node";
/// An estimate until it is measured with several million files.
const MEMORY: u64 = 2 << 30;
/// The clock of the server for backups may differ from ours by so much. A note that is too early only makes it wait.
const CLOCKS_MS: u64 = 10 * 60_000;
/// The core waits an hour, and twelve for taking away. It must not give the work to somebody else while restic runs.
const SHORT: Duration = Duration::from_secs(50 * 60);
/// Asking for backups that nobody knows. What is left waits for another day.
const ONE_BY_ONE: Duration = Duration::from_secs(30 * 60);
const LONG: Duration = Duration::from_secs(11 * 3600);

/// Until the core has nothing more to do. Says what was done.
pub async fn chores(say: &mut (dyn FnMut(String) + Send)) -> Done {
    if !rustix::process::geteuid().is_root() {
        return Err(fault("this needs root").fix(format!("sudo systemctl start {UNIT}")));
    }
    let now = backup::config()?;
    // The same place twice is the one for new backups.
    let old = backup::before()?.filter(|o| now.as_ref().is_none_or(|n| n.to != o.to));
    let bucket = now.iter().chain(&old).any(|c| c.to.starts_with("s3://"));
    if !bucket || !Path::new(restic::PROGRAM).is_file() {
        return Ok(());
    }
    let before = old.as_ref().map(|c| c.to.clone()).unwrap_or_default();
    let lock = std::fs::File::create(format!("/run/{UNIT}.lock")).map_err(|e| fault(e.to_string()))?;
    if rustix::fs::flock(&lock, rustix::fs::FlockOperation::NonBlockingLockExclusive).is_err() {
        return Err(fault("this work is already being done"));
    }
    let (installation, member) = member::installation()?;
    loop {
        let q = ClusterRequest::BackupChore { member: member.clone(), before: before.clone() };
        let chore = match backup::core(q).await {
            Err(f) if f.code == "NotLeader" => return Ok(()),
            r => r?,
        };
        let ClusterReply::BackupChore(chore) = chore else {
            return Err(fault("the core gave an answer of another kind"));
        };
        let Some(chore) = chore else { return Ok(()) };
        let (volume, number) = (chore.volume.clone(), chore.number);
        let mut more = More::default();
        let there = async {
            let c = now.iter().chain(&old).find(|c| chore.place.is_empty() || c.to == chore.place);
            let c = c.ok_or_else(|| format!("this member has no login for {}", chore.place))?;
            the_same(c, &installation, chore.since).await?;
            let place = c.volume(&installation, &volume, number).map_err(|f| f.text)?;
            let begun = backup::now_ms();
            let password = password(&chore.key).await?;
            let chore = (&chore.what, &chore.read);
            let r = work(chore, kermanich_gate::Bucket(place), &password, &mut more, |limit| Restic {
                program: restic::PROGRAM.into(),
                run: format!("/run/{UNIT}").into(),
                unit: Some(Unit {
                    name: format!("{UNIT}-restic"),
                    with: format!("{UNIT}.service"),
                    memory: MEMORY,
                    limit,
                }),
                watch: Watch::default(),
            })
            .await;
            if let Ok(there) = &r
                && let Some(note) = worth_a_note(chore.0, there)
            {
                let (id, at) = ((&volume, number), begun.saturating_sub(CLOCKS_MS));
                let n = c.note(&installation, id, at, note, "a volume of kermanich").await;
                if let Err(f) = n {
                    let no = format!(
                        "the server for backups did not take the note, so nothing hidden goes: {}",
                        f.text
                    );
                    // After a check there is another one in a week. This one would never be said again.
                    if note == Note::Gone {
                        return Err(no);
                    }
                    say(format!("volume {volume}: its check was good, and {no}"));
                }
            }
            r
        }
        .await;
        say(match &there {
            Ok(l) => format!("volume {volume}, history {number}: {} backups are there", l.len()),
            Err(e) => format!("volume {volume}, history {number}: {e}"),
        });
        // Also a failure, or the core would wait for hours.
        backup::core(ClusterRequest::BackupChoreDone(ChoreDone {
            volume,
            number,
            there,
            id: chore.id,
            found: more.found,
            taken: more.taken,
        }))
        .await?;
    }
}
/// Another server can have a bucket with the same name, for example when only `--endpoint` was changed. There nothing of
/// ours would be found, and that must never count as "it is gone".
async fn the_same(c: &kermanich_backup::Config, installation: &str, since: u64) -> Result<(), String> {
    if since == 0 {
        return Ok(());
    }
    let all = c.place(installation).map_err(|f| f.text)?.list().await.map_err(|f| f.text)?;
    if was_there(all.iter().map(|f| f.time), since) {
        return Ok(());
    }
    Err(format!(
        "{} has no backup of the control plane from {} or before, so it is not the place that it was",
        c.to,
        kermanich_backup::clock(since)
    ))
}
/// What a member learns besides the list.
#[derive(Default)]
struct More {
    found: Vec<Found>,
    taken: bool,
}
/// The name of a backup has only seconds.
fn was_there(mut times: impl Iterator<Item = u64>, since: u64) -> bool {
    times.any(|t| t / 1000 <= since / 1000)
}
/// What the server for backups has to hear after this work.
fn worth_a_note(what: &ChoreKind, there: &BTreeSet<String>) -> Option<Note> {
    match what {
        ChoreKind::Check { known, .. } => oldest(there, known).map(|since| Note::Whole { since }),
        ChoreKind::End => there.is_empty().then_some(Note::Gone),
        ChoreKind::Begin | ChoreKind::Look | ChoreKind::Tidy { .. } => None,
    }
}
/// Of those that are there. A thief who hides backups cannot make the rest look older than it is.
fn oldest(there: &BTreeSet<String>, known: &BTreeMap<String, u64>) -> Option<u64> {
    known.iter().filter(|(id, _)| there.contains(*id)).map(|(_, at)| *at).min()
}
/// The courier gives it out in an envelope that only the agent on this machine can open.
async fn password(k: &VersionRef) -> Result<Hidden, String> {
    let args =
        ["backup-key", k.namespace.as_str(), k.secret.as_str(), &k.version.to_string()].map(str::to_owned);
    let run = tokio::process::Command::new(AGENT).args(args).stdin(Stdio::null()).kill_on_drop(true).output();
    let o = tokio::time::timeout(Duration::from_secs(60), run).await;
    let o = o.map_err(|_| "the agent did not give the key within a minute")?;
    let o = o.map_err(|e| format!("{AGENT}: {e}"))?;
    let out = Hidden::new(o.stdout);
    if !o.status.success() || out.reveal().is_empty() {
        return Err(format!("its key does not come: {}", String::from_utf8_lossy(&o.stderr).trim()));
    }
    Ok(out)
}
/// Everything that a person needs to bring the files of a volume back with the ordinary restic, in a new folder.
pub async fn hand_out(namespace: String, label: &str, to: &Path) -> Result<String, Fault> {
    if !rustix::process::geteuid().is_root() {
        return Err(fault("this needs root on a member"));
    }
    let c = backup::config()?.ok_or_else(|| fault("no backup is set up here"))?;
    let (installation, member) = member::installation()?;
    let q = ClusterRequest::BackupKeys { namespace, label: label.into(), member };
    let ClusterReply::BackupKeys(all) = backup::core(q).await? else {
        return Err(fault("the core gave an answer of another kind"));
    };
    let mut files = vec![];
    for k in &all {
        // The courier hears of it a moment later.
        let end = Instant::now() + Duration::from_secs(60);
        let word = loop {
            match password(&k.key).await {
                Ok(w) => break w,
                Err(e) if Instant::now() > end => return Err(fault(e)),
                Err(_) => tokio::time::sleep(Duration::from_secs(2)).await,
            }
        };
        files.push((k.number, c.for_restic(&installation, &k.volume, k.number)?, word));
    }
    let at = |e: std::io::Error| fault(format!("{}: {e}", to.display()));
    // One that exists may hold those of another volume.
    std::fs::DirBuilder::new().mode(0o700).create(to).map_err(at)?;
    let write = |name: &str, content: &[u8]| {
        let f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o400).open(to.join(name));
        f.and_then(|mut f| f.write_all(content).and_then(|()| f.sync_all())).map_err(at)
    };
    for (number, _, word) in &files {
        write(&format!("password-{number}"), word.reveal())?;
    }
    if let Some(ca) = &c.ca {
        write("ca.pem", &std::fs::read(ca).map_err(|e| fault(format!("{}: {e}", ca.display())))?)?;
    }
    let places: Vec<(u32, String)> = files.into_iter().map(|f| (f.0, f.1)).collect();
    let text = page(label, &places, c.ca.is_some());
    write("README.txt", text.as_bytes())?;
    Ok(text)
}
fn page(label: &str, places: &[(u32, String)], ca: bool) -> String {
    let mut t = format!(
        "The backups of {label}, without kermanich.\n\n\
         You need this folder, restic 0.20.0 or later (https://restic.net), and a login that may read the place.\n\
         Whoever has the same can read all of these backups.\n\n\
         In this folder, as root:\n\n  \
         export AWS_ACCESS_KEY_ID=<login> AWS_SECRET_ACCESS_KEY=<its password>\n"
    );
    let ca = if ca { " --cacert ca.pem" } else { "" };
    for (number, place) in places {
        let restic = format!("restic -r {place} --password-file password-{number}{ca}");
        t += &format!("\n  {restic} snapshots\n  {restic} restore latest --target out --sparse --verify\n");
    }
    t + "\nThe files are then in out/data. Another moment: its ID from the first command instead of `latest`.\n"
}
/// The answer to `Work::About`. One that the password does not open is not in it.
fn about(v: &serde_json::Value) -> Vec<Found> {
    let one = |s: &serde_json::Value| {
        let id = s["id"].as_str().filter(|s| is_hash(s))?.to_owned();
        let at = kermanich_backup::millis(s["time"].as_str()?)?;
        let n = |k: &str| s["summary"][k].as_u64().unwrap_or(0);
        let (files, bytes) = (n("total_files_processed"), n("total_bytes_processed"));
        Some(Found { id, at, files, bytes })
    };
    v.as_array().into_iter().flatten().filter_map(one).collect()
}
fn why(t: Trouble) -> String {
    match t {
        Trouble::No(w) | Trouble::Away(w) => w,
    }
}
/// Does it, and then says which backups are there. The list comes from the place, and not from restic.
async fn work<P: Place + Clone>(
    (what, read): (&ChoreKind, &BTreeSet<String>),
    place: P,
    password: &Hidden,
    more: &mut More,
    restic: impl Fn(Duration) -> Restic,
) -> Result<BTreeSet<String>, String> {
    let (_tell, mut stop) = watch::channel(false);
    let since = Instant::now();
    let said = |f: restic::Failed| f.why;
    let mut run = async |rights: &Rights, w: Work, limit: Duration| {
        let gate = Arc::new(Gate::new(place.clone(), rights.clone()));
        let left = limit.saturating_sub(since.elapsed());
        restic(left).run(&gate, password, &w, &mut stop).await
    };
    match what {
        ChoreKind::Begin => {
            // restic writes this file last. So one whose answer was lost is complete, and is not made again.
            if place.size(File::CONFIG).await.map_err(why)?.is_none() {
                run(&Rights::Begin, Work::Begin, SHORT).await.map_err(said)?;
            }
            // Before a machine relies on it: the password opens it.
            let opened = run(&Rights::Read, Work::Open, SHORT).await;
            more.taken = opened.as_ref().is_err_and(|f| f.locked);
            opened.map_err(said)?;
        }
        ChoreKind::Look if read.is_empty() => {}
        ChoreKind::Look => {
            // restic refuses all of them because of a single one that it cannot read. So then each alone. One that fails
            // stays unknown, and the core asks again on another day.
            match run(&Rights::Read, Work::About(read.iter().cloned().collect()), SHORT).await {
                Ok(v) => more.found = about(&v),
                Err(_) => {
                    for id in read {
                        if since.elapsed() > ONE_BY_ONE {
                            break;
                        }
                        let one = run(&Rights::Read, Work::About(vec![id.clone()]), SHORT).await;
                        more.found.extend(one.iter().flat_map(about));
                    }
                }
            }
        }
        ChoreKind::Tidy { snapshots } => {
            let rights = Rights::Tidy { snapshots: snapshots.clone() };
            run(&rights, Work::Forget(snapshots.iter().cloned().collect()), LONG).await.map_err(said)?;
            run(&rights, Work::Prune, LONG).await.map_err(said)?;
        }
        ChoreKind::End => {
            let end = async {
                if !place.list(Kind::Snapshot).await?.is_empty() {
                    return Ok(());
                }
                // The config last, so that a look at the place shows whether this came to its end.
                for kind in [Kind::Index, Kind::Data, Kind::Key] {
                    for (name, _) in place.list(kind).await? {
                        place.remove(File { kind, name }).await?;
                    }
                }
                place.remove(File::CONFIG).await
            };
            let r = tokio::time::timeout(LONG, end).await;
            r.map_err(|_| "it took too long".to_owned())?.map_err(why)?;
        }
        ChoreKind::Check { part, .. } => {
            run(&Rights::Read, Work::Check { part: part.clone() }, LONG).await.map_err(said)?;
        }
    }
    let there = place.list(Kind::Snapshot).await.map_err(why)?;
    Ok(there.into_iter().map(|f| f.0).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use kermanich_gate::{Bytes, Said};
    use std::{collections::BTreeMap, path::PathBuf, sync::Mutex};

    #[derive(Clone, Default)]
    struct Memory(Arc<Mutex<BTreeMap<File, Bytes>>>, bool);
    impl Place for Memory {
        fn list(&self, kind: Kind) -> Said<'_, Vec<(String, u64)>> {
            let l = self
                .0
                .lock()
                .unwrap()
                .keys()
                .filter(|f| f.kind == kind)
                .map(|f| (f.name.clone(), 1))
                .collect();
            let r = if self.1 { Err(Trouble::Away("half of the list is missing".into())) } else { Ok(l) };
            Box::pin(async move { r })
        }
        fn size(&self, file: File) -> Said<'_, Option<u64>> {
            let there = self.0.lock().unwrap().contains_key(&file);
            Box::pin(async move { Ok(there.then_some(1)) })
        }
        fn read(&self, _: File, _: u64, _: Option<u64>) -> Said<'_, Option<Bytes>> {
            Box::pin(async { Ok(None) })
        }
        fn write(&self, _: File, _: String, _: Bytes) -> Said<'_, ()> {
            Box::pin(async { Ok(()) })
        }
        fn remove(&self, file: File) -> Said<'_, ()> {
            self.0.lock().unwrap().remove(&file);
            Box::pin(async { Ok(()) })
        }
    }
    #[test]
    fn a_place_without_our_old_backups_is_another_one() {
        assert!(!was_there([].into_iter(), 5_000), "an empty one says nothing about what was there");
        assert!(!was_there([6_000, 9_000].into_iter(), 5_999), "somebody began anew there");
        assert!(was_there([5_000, 9_000].into_iter(), 5_999));
    }
    #[test]
    fn restic_says_what_a_backup_is() {
        let id = "ab".repeat(32);
        let v = serde_json::json!([
            { "id": id, "time": "2026-12-22T14:20:00.5+01:00",
              "summary": { "total_files_processed": 3, "total_bytes_processed": 70 } },
            { "id": "../x", "time": "2026-12-22T14:20:00Z" },
            { "id": id, "time": "yesterday" },
        ]);
        let at = kermanich_backup::millis("2026-12-22T13:20:00.5Z").unwrap();
        assert_eq!(about(&v), [Found { id, at, files: 3, bytes: 70 }]);
        assert_eq!(about(&serde_json::Value::Null), []);
    }
    struct Fake(PathBuf);
    impl Drop for Fake {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    impl Fake {
        /// It notes the first word of each work, and fails at `bad`.
        fn new(name: &str, bad: &str) -> Fake {
            Fake::that(name, &format!("[ \"$4\" != \"{bad}\" ]"))
        }
        fn that(name: &str, does: &str) -> Fake {
            let d = std::env::temp_dir().join(format!("kv-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&d);
            std::fs::create_dir_all(&d).unwrap();
            let t = format!("#!/bin/sh\nread -r p\necho \"$4\" >> {0}/did\n{does}\n", d.display());
            // Another process writes it. A test beside this one that starts a program would hold our open file for a moment,
            // and Linux runs no file that somebody writes to.
            let made = std::process::Command::new("sh")
                .args(["-c", "printf %s \"$1\" > \"$0\" && chmod 755 \"$0\""])
                .args([d.join("restic").as_os_str(), t.as_ref()])
                .status();
            assert!(made.unwrap().success());
            Fake(d)
        }
        async fn does(&self, what: ChoreKind, place: &Memory) -> Result<BTreeSet<String>, String> {
            let restic = |_| Restic {
                program: self.0.join("restic"),
                run: self.0.join("run"),
                unit: None,
                watch: Watch::default(),
            };
            work(
                (&what, &BTreeSet::new()),
                place.clone(),
                &Hidden::new(b"marker".to_vec()),
                &mut More::default(),
                restic,
            )
            .await
        }
        fn did(&self) -> String {
            std::fs::read_to_string(self.0.join("did")).unwrap_or_default().replace('\n', " ")
        }
    }
    #[tokio::test]
    async fn one_bad_file_does_not_hide_the_good_backups() {
        let (good, bad) = ("ab".repeat(32), "cd".repeat(32));
        let one = |id: &str| format!(r#"{{"id":"{id}","time":"2026-12-22T14:20:00Z"}}"#);
        let does = format!("case \"$*\" in *{bad}*) exit 1;; esac\necho '[{}]'", one(&good));
        let f = Fake::that("about", &does);
        let restic = |_| Restic {
            program: f.0.join("restic"),
            run: f.0.join("run"),
            unit: None,
            watch: Watch::default(),
        };
        let place = Memory::default();
        for name in [&good, &bad] {
            place.0.lock().unwrap().insert(File { kind: Kind::Snapshot, name: name.clone() }, Bytes::new());
        }
        let read = BTreeSet::from([good.clone(), bad.clone()]);
        let mut more = More::default();
        let password = Hidden::new(b"marker".to_vec());
        let w = work((&ChoreKind::Look, &read), place, &password, &mut more, restic);
        assert_eq!(w.await.unwrap(), read, "both are there");
        assert_eq!(more.found.iter().map(|f| &f.id).collect::<Vec<_>>(), [&good]);
        assert_eq!(f.did(), "snapshots snapshots snapshots ");
    }
    #[test]
    fn the_note_names_only_what_is_there() {
        let known = BTreeMap::from([("a".to_owned(), 10), ("b".into(), 20), ("c".into(), 30)]);
        let there = |l: &[&str]| l.iter().map(|s| (*s).to_owned()).collect::<BTreeSet<_>>();
        assert_eq!(oldest(&there(&["b", "c", "new"]), &known), Some(20), "somebody hid the oldest");
        assert_eq!(oldest(&there(&["new"]), &known), None, "nobody knows of when that is");
    }
    #[test]
    fn a_person_can_copy_the_lines() {
        let p = "s3:https://s3.example.com/example-backup/home/volumes/01kd/2".to_owned();
        let t = page("Volume/uploads", &[(1, p.replace("/2", "/1")), (2, p.clone())], true);
        let line = format!("  restic -r {p} --password-file password-2 --cacert ca.pem restore latest");
        assert!(t.contains(&line) && t.contains("--password-file password-1 "), "{t}");
    }
    fn backup(c: char) -> File {
        File { kind: Kind::Snapshot, name: c.to_string().repeat(64) }
    }

    #[tokio::test]
    async fn a_repository_is_made_once() {
        let (f, p) = (Fake::new("once", "-"), Memory::default());
        assert_eq!(f.does(ChoreKind::Begin, &p).await.unwrap().len(), 0);
        assert_eq!(f.did(), "init cat ");
        // Its answer was lost, and the core orders it again.
        p.0.lock().unwrap().insert(File::CONFIG, Bytes::new());
        f.does(ChoreKind::Begin, &p).await.unwrap();
        assert_eq!(f.did(), "init cat cat ");
        // Another password opens it: no machine may write there.
        assert!(Fake::new("other", "cat").does(ChoreKind::Begin, &p).await.is_err());
    }
    #[tokio::test]
    async fn what_nothing_needs_goes_only_after_the_backups() {
        let p = Memory::default();
        p.0.lock().unwrap().insert(backup('a'), Bytes::new());
        let tidy = || ChoreKind::Tidy { snapshots: ["b".repeat(64)].into() };
        let f = Fake::new("tidy", "-");
        assert_eq!(f.does(tidy(), &p).await.unwrap(), BTreeSet::from(["a".repeat(64)]));
        assert_eq!(f.did(), "forget prune ");
        let f = Fake::new("stays", "forget");
        assert!(f.does(tidy(), &p).await.is_err());
        assert_eq!(f.did(), "forget ");
    }
    /// Only when the place itself says that there is no backup any more, whatever the core believes.
    #[tokio::test]
    async fn what_is_left_goes_only_without_backups() {
        let (f, p) = (Fake::new("end", "-"), Memory::default());
        let left = [Kind::Index, Kind::Data, Kind::Key].map(|kind| File { kind, name: "c".repeat(64) });
        let fill = |p: &Memory| {
            p.0.lock().unwrap().extend(left.iter().chain([&File::CONFIG]).map(|f| (f.clone(), Bytes::new())))
        };
        fill(&p);
        p.0.lock().unwrap().insert(backup('a'), Bytes::new());
        let there = f.does(ChoreKind::End, &p).await.unwrap();
        assert_eq!((there.len(), p.0.lock().unwrap().len()), (1, 5));
        assert_eq!(worth_a_note(&ChoreKind::End, &there), None);
        p.0.lock().unwrap().remove(&backup('a'));
        let there = f.does(ChoreKind::End, &p).await.unwrap();
        assert!(p.0.lock().unwrap().is_empty());
        assert_eq!(worth_a_note(&ChoreKind::End, &there), Some(Note::Gone));
        // Nobody knows whether there is one.
        let p = Memory(Default::default(), true);
        fill(&p);
        assert!(f.does(ChoreKind::End, &p).await.is_err());
        assert_eq!((p.0.lock().unwrap().len(), f.did().as_str()), (4, ""));
    }
    #[tokio::test]
    async fn a_list_that_breaks_off_is_an_error() {
        let (f, p) = (Fake::new("list", "-"), Memory(Default::default(), true));
        assert_eq!(f.does(ChoreKind::Look, &p).await.unwrap_err(), "half of the list is missing");
        assert_eq!(f.did(), "", "nobody needs restic for that");
    }
}
