//! Two repairs of a store that does not run: leaving out a record that stops every member, and going on
//! with one member after the majority is lost for good.
use crate::disk::{Dirs, Opened, claim, new_id, open_files, replay, take_lock};
use crate::state::{Redb, State};
use crate::*;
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
