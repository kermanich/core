//! Two repairs of a store that does not run: leaving out a record that stops every member, and going on
//! with one member after the majority is lost for good.
use crate::disk::{Dirs, Opened, claim, filled, new_id, open_files, replay, take_lock};
use crate::state::{Redb, State};
use crate::*;
use crate::{member, saved};
use std::io;
use std::path::Path;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Recovered {
    /// Everything up to here is in the recovered store.
    pub last: u64,
    /// Records after this one were not known to be confirmed. They are kept, although some of them may
    /// have been reported as failed or unclear.
    pub sure: u64,
    /// When the leader wrote the last record, in milliseconds since 1970. What others confirmed after it is
    /// lost.
    pub time: u64,
    /// Members that must never come back with their old data.
    pub gone: Vec<Place>,
}
fn other(e: impl std::fmt::Display) -> io::Error {
    io::Error::other(e.to_string())
}

/// Makes this folder a store of one member, with everything that it has. The other members belong to
/// another history from now on and are refused.
pub fn recover(dir: &Path, o: &Options) -> Result<Recovered, OpenError> {
    let _lock = take_lock(&*o.files, dir)?;
    let d = Dirs::new(&*o.files, dir)?;
    let Opened { state, mut hands, .. } = open_files(&d, o)?;
    let io = |error| OpenError::Io { path: dir.into(), error };
    let sure = state.revision();
    drop(state);
    let mut state = Redb::open(&*o.files, &d.state, o.cache).map_err(|e| io(other(e)))?;
    let records = hands.log.records.clone();
    let at = records.ends().1.unwrap_or((0, 0));
    if at.1 == 0 && sure == 0 {
        return Err(io(other("there is nothing to recover here")));
    }
    replay(&d, o.keeper.as_deref(), &mut state, &hands.log, at.1, &hands.member.now.skip)
        .map_err(|e| io(other(e)))?;
    // Only for people. After a snapshot of another member the log may be shorter, or empty.
    let from = at.1.saturating_sub(100).max(records.first_file()).max(1);
    let time = records.read_raw(from, at.1 + 1).unwrap_or_default();
    let time = time.iter().map(|r| r.time).max().unwrap_or(0);
    let view = state.view().map_err(|e| io(other(e)))?;
    let members = crate::disk::applied(&*view).map_err(|e| io(other(e)))?.1;
    let own = hands.member.now.id;
    let gone = members.nodes().filter(|(id, _)| **id != own).map(|(_, p)| p.clone()).collect();
    let place = members.get_node(&own).cloned().unwrap_or_else(|| o.place.clone());
    let at = (at.0, at.1.max(view.revision()));
    // A new number, because the old one may have voted in terms that nobody here knows.
    let id = new_id();
    claim(&mut state, at, id, place, new_id()).map_err(|e| io(other(e)))?;
    let mut m = hands.member.now.clone();
    (m.id, m.vote, m.purged, m.friends) =
        (id, Some((at.0.max(m.vote.map_or(0, |v| v.0)), id, false)), Some(at), vec![]);
    hands.member.save(m).map_err(io)?;
    Ok(Recovered { last: at.1, sure, time, gone })
}

/// Fills an empty folder with a snapshot of another store, which may have had any number of members. The
/// result has one member and a history of its own, so nobody from before is let in.
pub fn refill(dir: &Path, o: &Options, snapshot: &Path) -> Result<u64, OpenError> {
    let files = &*o.files;
    let _lock = take_lock(files, dir)?;
    let d = Dirs::new(files, dir)?;
    let io = |error| OpenError::Io { path: dir.into(), error };
    let used = files.exists(&d.state) || files.exists(&dir.join(member::FILE));
    if used
        || !files.list(&d.log).map_err(io)?.is_empty()
        || !files.list(&d.snapshots).map_err(io)?.is_empty()
    {
        return Err(io(other("there is a store here already")));
    }
    let wrong = |e: String| OpenError::Io { path: snapshot.into(), error: other(e) };
    let (revision, known) = saved::check(files, snapshot).map_err(wrong)?;
    let mut state = filled(files, &d, o, Some(snapshot)).map_err(wrong)?;
    let at = (known.term.unwrap_or(0), revision);
    let id = new_id();
    claim(&mut state, at, id, o.place.clone(), new_id()).map_err(|e| io(other(e)))?;
    // The format of the snapshot, which this program must be able to read.
    let format = state.view().map(|v| crate::disk::format_of(&*v)).map_err(|e| wrong(e.to_string()))?;
    if format > kermanich_proto::version::FORMAT {
        return Err(wrong(format!("the snapshot has format {format}, newer than this program reads")));
    }
    // Last, because a folder with this file counts as a store.
    let m = member::Member {
        id,
        vote: Some((at.0, id, false)),
        purged: Some(at),
        installed: revision,
        skip: vec![],
        friends: vec![],
        format,
    };
    member::MemberFile::create(&o.files, dir, m).map_err(io)?;
    Ok(revision)
}
/// Whether a snapshot can be restored: does it, in an empty folder, opens the result and reads every row.
/// Gives the revision and the number of rows.
pub fn prove(snapshot: &Path, empty: &Path) -> Result<(u64, u64), OpenError> {
    let o = Options::default();
    let revision = refill(empty, &o, snapshot)?;
    let wrong = |e: String| OpenError::Io { path: snapshot.into(), error: other(e) };
    let _lock = take_lock(&*o.files, empty)?;
    let Opened { state, .. } = open_files(&Dirs::new(&*o.files, empty)?, &o)?;
    let view = state.view().map_err(|e| wrong(e.to_string()))?;
    crate::state::check(&*view).map_err(wrong)?;
    let mut rows = 0;
    view.each(&mut |_, _| {
        rows += 1;
        Ok(())
    })
    .map_err(wrong)?;
    if view.revision() != revision {
        return Err(wrong(format!("it holds revision {}, not {revision}", view.revision())));
    }
    Ok((revision, rows))
}

/// Everything that a store holds that does not run. Of one that was just recovered this is all that it has.
/// It can be read only as long as the file is open, so `read` has to give all that is wanted.
pub fn content<T>(
    dir: &Path,
    o: &Options,
    read: impl FnOnce(std::sync::Arc<dyn Snapshot>) -> T,
) -> Result<T, OpenError> {
    let _lock = take_lock(&*o.files, dir)?;
    let Opened { state, .. } = open_files(&Dirs::new(&*o.files, dir)?, o)?;
    let wrong = |e: String| OpenError::Io { path: dir.into(), error: other(e) };
    Ok(read(state.view().map_err(wrong)?.as_snapshot()))
}

/// Orders this member to leave out what a record writes. The same has to be done on every member, or
/// their content differs.
pub fn skip(dir: &Path, o: &Options, number: u64) -> Result<(), OpenError> {
    let _lock = take_lock(&*o.files, dir)?;
    let io = |error| OpenError::Io { path: dir.into(), error };
    let m = crate::member::MemberFile::load(&o.files, dir).map_err(|e| io(other(e)))?;
    let mut m = m.ok_or_else(|| io(other("there is no store here")))?;
    let mut new = m.now.clone();
    if !new.skip.contains(&number) {
        new.skip.push(number);
        m.save(new).map_err(io)?;
    }
    Ok(())
}
