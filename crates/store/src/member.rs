//! What a member must remember besides the log: who it is, whom it voted for, and where its log
//! begins. The file is replaced as a whole.
use crate::files::{Files, read, replace};
use crate::log::LogError;
use kermanich_proto::{tls::PublicKey, version, wire};
use serde::{Deserialize, Serialize};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub const FILE: &str = "member";
const MAGIC: &[u8; 8] = b"KERMMEM1";
/// Once newer formats may be written. Programs that cannot read those stop here: the file is the first that they
/// look at, so they change nothing else.
const FENCE: &[u8; 8] = b"KERMMEM2";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Member {
    /// Made together with the data. An empty disk means a new member with a new ID, so a machine that
    /// lost its votes never votes again under its old name.
    pub id: u64,
    /// Term, candidate, and whether a majority agreed.
    pub vote: Option<(u64, u64, bool)>,
    /// Term and number of the last record that the log no longer needs to have.
    pub purged: Option<(u64, u64)>,
    /// The state up to here came from another member, so the log may not reach it.
    pub installed: u64,
    /// Records that a person ordered to leave out.
    pub skip: Vec<u64>,
    /// The members that may fill a new member. Once it knows the list itself, that one counts.
    pub friends: Vec<PublicKey>,
    /// Formats up to this one may stand in this folder.
    #[serde(default = "first", skip_serializing_if = "is_first")]
    pub format: u32,
}
fn first() -> u32 {
    1
}
fn is_first(f: &u32) -> bool {
    *f <= 1
}

pub struct MemberFile {
    files: Arc<dyn Files>,
    path: PathBuf,
    pub now: Member,
}
impl MemberFile {
    pub fn load(files: &Arc<dyn Files>, dir: &Path) -> Result<Option<MemberFile>, LogError> {
        let path = dir.join(FILE);
        if !files.exists(&path) {
            return Ok(None);
        }
        let b = read(&**files, &path).map_err(|error| LogError::Io { path: path.clone(), error })?;
        let now = decode(&b).ok_or_else(|| LogError::Damaged {
            path: path.clone(),
            at: 0,
            record: 1,
            what:
                "this member no longer knows for whom it voted. With other members: remove this one, empty \
                   its folder and add it as a new one"
                    .into(),
        })?;
        if now.format > version::FORMAT {
            return Err(LogError::Newer { format: now.format });
        }
        Ok(Some(MemberFile { files: files.clone(), path, now }))
    }
    pub fn create(files: &Arc<dyn Files>, dir: &Path, now: Member) -> io::Result<MemberFile> {
        let mut f = MemberFile { files: files.clone(), path: dir.join(FILE), now: now.clone() };
        f.save(now)?;
        Ok(f)
    }
    /// Returns once the file is safe.
    pub fn save(&mut self, new: Member) -> io::Result<()> {
        let mut b = if new.format > 1 { FENCE } else { MAGIC }.to_vec();
        b.extend(wire::encode(&new)?);
        b.extend(crc32c::crc32c(&b).to_le_bytes());
        replace(&*self.files, &self.path, &b)?;
        self.now = new;
        Ok(())
    }
}
fn decode(b: &[u8]) -> Option<Member> {
    let (body, crc) = b.split_at_checked(b.len().checked_sub(4)?)?;
    if crc32c::crc32c(body).to_le_bytes() != crc {
        return None;
    }
    let body = body.strip_prefix(MAGIC).or_else(|| body.strip_prefix(FENCE))?;
    wire::decode(body).ok()
}
