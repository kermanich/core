//! One record of the log as bytes, on disk and between members.
//!
//! ```text
//! length u32 | crc32c u32 | version u8 | number u64 | group u64 | term u64 | time u64 | content
//! ```
//! The length counts everything after the checksum, and the checksum covers the length too.
//! `group` is the number of the first record that was written and flushed together with this one.
//! Version 1 is the log of one machine: its content is the writes of a batch that was accepted
//! already. In version 2 the content starts with its kind.
use crate::*;

const ALONE: u8 = 1;
const VERSION: u8 = 2;
pub(crate) const HEAD: usize = 8;
pub(crate) const FIXED: usize = 1 + 4 * 8;
/// Larger batches are refused before they reach the log. One has to fit into a message.
pub const MAX_RECORD: usize = 48 << 20;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Content {
    /// Its conditions are decided when it is applied, by every member alike.
    Batch(Arc<Batch>),
    /// A new leader writes one to find out what is confirmed.
    Blank,
    /// The members from here on.
    Members(Arc<[u8]>),
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    pub number: u64,
    pub group: u64,
    pub term: u64,
    /// Milliseconds since 1970, as the leader saw it.
    pub time: u64,
    pub content: Content,
}

fn key_size(k: &Key) -> usize {
    6 + k.table.len() + k.key.len()
}
/// Bytes that writes take in the log.
pub fn size_of(writes: &[Write]) -> usize {
    let one = |w: &Write| match w {
        Write::Put(k, v) => 5 + key_size(k) + v.len(),
        Write::Delete(k) => 1 + key_size(k),
    };
    HEAD + FIXED + writes.iter().map(one).sum::<usize>()
}
pub fn size_of_batch(b: &Batch) -> usize {
    let one = |c: &Condition| match c {
        Condition::Is(k, _) => 9 + key_size(k),
        Condition::Absent(k) => 1 + key_size(k),
    };
    size_of(&b.writes) + 14 + b.conditions.iter().map(one).sum::<usize>()
}

#[derive(Debug, PartialEq, Eq)]
pub struct Bad {
    pub what: &'static str,
    /// The checksum is right, so this is no torn write.
    pub(crate) whole: bool,
}
const fn bad(what: &'static str) -> Bad {
    Bad { what, whole: false }
}

fn put_key(out: &mut Vec<u8>, k: &Key) {
    out.extend((k.table.len() as u16).to_le_bytes());
    out.extend((k.key.len() as u32).to_le_bytes());
    out.extend(k.table.as_bytes());
    out.extend(k.key.as_bytes());
}
impl Record {
    pub fn size(&self) -> usize {
        match &self.content {
            Content::Batch(b) => size_of_batch(b),
            Content::Blank => HEAD + FIXED + 1,
            Content::Members(m) => HEAD + FIXED + 1 + m.len(),
        }
    }
    pub fn encode(&self, out: &mut Vec<u8>) {
        let start = out.len();
        out.extend([0; HEAD]);
        out.push(VERSION);
        for n in [self.number, self.group, self.term, self.time] {
            out.extend(n.to_le_bytes());
        }
        match &self.content {
            Content::Batch(b) => {
                out.push(0);
                out.push(u8::from(b.urgent) | u8::from(b.term.is_some()) << 1);
                if let Some(t) = b.term {
                    out.extend(t.to_le_bytes());
                }
                out.extend((b.conditions.len() as u32).to_le_bytes());
                for c in &b.conditions {
                    match c {
                        Condition::Absent(k) => {
                            out.push(0);
                            put_key(out, k);
                        }
                        Condition::Is(k, r) => {
                            out.push(1);
                            put_key(out, k);
                            out.extend(r.to_le_bytes());
                        }
                    }
                }
                for w in &b.writes {
                    out.push(matches!(w, Write::Delete(_)) as u8);
                    put_key(out, w.key());
                    if let Write::Put(_, v) = w {
                        out.extend((v.len() as u32).to_le_bytes());
                        out.extend(v);
                    }
                }
            }
            Content::Blank => out.push(1),
            Content::Members(m) => {
                out.push(2);
                out.extend(m.iter());
            }
        }
        let len = ((out.len() - start - HEAD) as u32).to_le_bytes();
        out[start..start + 4].copy_from_slice(&len);
        let crc = crc32c::crc32c_append(crc32c::crc32c(&len), &out[start + HEAD..]);
        out[start + 4..start + 8].copy_from_slice(&crc.to_le_bytes());
    }

    /// The record at the start of `b` and its size, or what is wrong with it.
    pub fn decode(b: &[u8]) -> Result<(Record, usize), Bad> {
        let body = frame(b)?;
        let (fixed, rest) = body.split_at(FIXED);
        let n = |i: usize| u64::from_le_bytes(fixed[1 + i * 8..9 + i * 8].try_into().unwrap());
        let content = match fixed[0] {
            ALONE => writes_of(rest)
                .map(|writes| Content::Batch(Arc::new(Batch { writes, urgent: true, ..Batch::default() }))),
            VERSION => content_of(rest),
            _ => return Err(Bad { what: "it was written by another version of kermanich", whole: true }),
        };
        let content = content.ok_or(Bad { what: "its content cannot be read", whole: true })?;
        Ok((Record { number: n(0), group: n(1), term: n(2), time: n(3), content }, HEAD + body.len()))
    }
}

/// Whether a good record was written by a store without members.
pub(crate) fn alone(b: &[u8]) -> bool {
    b[HEAD] == ALONE
}
/// Checks length and checksum only.
fn frame(b: &[u8]) -> Result<&[u8], Bad> {
    if b.len() < HEAD {
        return Err(bad("it is cut off"));
    }
    let len = u32::from_le_bytes(b[..4].try_into().unwrap()) as usize;
    // The first version allowed more.
    if !(FIXED..=256 << 20).contains(&len) {
        return Err(bad("its length makes no sense"));
    }
    let body = b.get(HEAD..HEAD + len).ok_or(bad("it is cut off"))?;
    let crc = crc32c::crc32c_append(crc32c::crc32c(&b[..4]), body);
    if crc.to_le_bytes() != b[4..8] { Err(bad("its checksum is wrong")) } else { Ok(body) }
}

fn take<'a>(b: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
    let (a, rest) = b.split_at_checked(n)?;
    *b = rest;
    Some(a)
}
fn long(b: &mut &[u8]) -> Option<usize> {
    Some(u32::from_le_bytes(take(b, 4)?.try_into().ok()?) as usize)
}
fn number(b: &mut &[u8]) -> Option<u64> {
    Some(u64::from_le_bytes(take(b, 8)?.try_into().ok()?))
}
fn key_of(b: &mut &[u8]) -> Option<Key> {
    let t = u16::from_le_bytes(take(b, 2)?.try_into().ok()?) as usize;
    let k = long(b)?;
    let table = String::from_utf8(take(b, t)?.to_vec()).ok()?;
    Some(Key { table, key: String::from_utf8(take(b, k)?.to_vec()).ok()? })
}
fn writes_of(mut b: &[u8]) -> Option<Vec<Write>> {
    let mut out = Vec::new();
    while !b.is_empty() {
        let kind = take(&mut b, 1)?[0];
        let key = key_of(&mut b)?;
        out.push(match kind {
            0 => {
                let n = long(&mut b)?;
                Write::Put(key, take(&mut b, n)?.to_vec())
            }
            1 => Write::Delete(key),
            _ => return None,
        });
    }
    Some(out)
}
fn content_of(mut b: &[u8]) -> Option<Content> {
    match take(&mut b, 1)?[0] {
        0 => {
            let flags = take(&mut b, 1)?[0];
            let term = if flags & 2 != 0 { Some(number(&mut b)?) } else { None };
            let n = long(&mut b)?;
            let mut conditions = Vec::new();
            for _ in 0..n {
                let kind = take(&mut b, 1)?[0];
                let key = key_of(&mut b)?;
                conditions.push(match kind {
                    0 => Condition::Absent(key),
                    1 => Condition::Is(key, number(&mut b)?),
                    _ => return None,
                });
            }
            let writes = writes_of(b)?;
            Some(Content::Batch(Arc::new(Batch { conditions, writes, urgent: flags & 1 != 0, term })))
        }
        1 if b.is_empty() => Some(Content::Blank),
        2 => Some(Content::Members(b.into())),
        _ => None,
    }
}
/// Looks at every byte after a broken record for a good one of a group that began after `broken`.
/// A later group starts only after a flush, so a broken record is a torn write exactly when no good
/// record of a *later group* follows it.
pub(crate) fn later_group(b: &[u8], from: usize, broken: u64) -> Option<(u64, usize)> {
    (from..b.len().saturating_sub(HEAD + FIXED - 1)).find_map(|at| {
        let h = &b[at..];
        let n = |i: usize| u64::from_le_bytes(h[HEAD + 1 + i * 8..HEAD + 9 + i * 8].try_into().unwrap());
        // Cheap tests first: a checksum at every byte would take minutes.
        let likely =
            matches!(h[HEAD], ALONE | VERSION) && n(1) > broken && n(0) >= n(1) && n(0) - broken < 1 << 32;
        (likely && frame(h).is_ok()).then(|| (n(0), at))
    })
}
/// The log of one machine, for the test that reads it.
#[cfg(test)]
pub(crate) fn encode_alone(number: u64, group: u64, writes: &[Write], out: &mut Vec<u8>) {
    let start = out.len();
    out.extend([0; HEAD]);
    out.push(ALONE);
    for n in [number, group, 1, 1_700_000_000_000] {
        out.extend(n.to_le_bytes());
    }
    for w in writes {
        out.push(matches!(w, Write::Delete(_)) as u8);
        put_key(out, w.key());
        if let Write::Put(_, v) = w {
            out.extend((v.len() as u32).to_le_bytes());
            out.extend(v);
        }
    }
    let len = ((out.len() - start - HEAD) as u32).to_le_bytes();
    out[start..start + 4].copy_from_slice(&len);
    let crc = crc32c::crc32c_append(crc32c::crc32c(&len), &out[start + HEAD..]);
    out[start + 4..start + 8].copy_from_slice(&crc.to_le_bytes());
}
