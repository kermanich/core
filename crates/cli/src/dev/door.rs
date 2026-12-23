//! What the two ends of the door say to each other. First the word, then a line with what is wanted, and the
//! answer `ok` or `error …`. After that both sides are free to talk.
//!
//! What is sent as a whole comes in pieces with their length, and an empty one at the end. Closing one half of a
//! connection would do the same, but not every way into a VM passes that on.
use super::fault;
use kermanich_proto::Fault;
use std::{
    io::{self, Read, Write},
    os::fd::OwnedFd,
    path::Path,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::UnixStream,
};

/// Port of the door in the VM.
pub const PORT: u32 = 14650;
const LONGEST: usize = 4096;
const PIECE: usize = 256 << 10;

/// One line, and not a byte more: the rest belongs to somebody else.
pub async fn line(s: &mut UnixStream) -> io::Result<String> {
    let mut l = vec![];
    loop {
        match s.read_u8().await? {
            b'\n' => return String::from_utf8(l).map_err(|_| io::ErrorKind::InvalidData.into()),
            _ if l.len() == LONGEST => return Err(io::ErrorKind::InvalidData.into()),
            b => l.push(b),
        }
    }
}
/// For reading and writing every connected socket is the same, so one type is enough for all of them.
pub fn stream(s: impl Into<OwnedFd>) -> io::Result<UnixStream> {
    let s = std::os::unix::net::UnixStream::from(s.into());
    s.set_nonblocking(true)?;
    UnixStream::from_std(s)
}
pub fn blocking(s: UnixStream) -> io::Result<std::os::unix::net::UnixStream> {
    let s = s.into_std()?;
    s.set_nonblocking(false).map(|()| s)
}

/// Asks the process that holds the VM, and gives the connection when the answer is `ok`.
pub async fn ask(run: &Path, what: &str) -> Result<UnixStream, Fault> {
    let gone = |e: io::Error| fault(format!("the VM does not answer: {e}")).fix("kermanich dev status");
    let mut s = UnixStream::connect(run.join("door.sock"))
        .await
        .map_err(|_| fault("the VM does not run").fix("kermanich dev up"))?;
    s.write_all(format!("{what}\n").as_bytes()).await.map_err(gone)?;
    let answer = line(&mut s).await.map_err(gone)?;
    match answer.strip_prefix("error ") {
        Some(e) => Err(fault(e)),
        None if answer == "ok" => Ok(s),
        None => Err(fault("the VM gave an answer of another kind").fix("kermanich dev upgrade")),
    }
}
/// The whole answer.
pub async fn text(run: &Path, what: &str) -> Result<String, Fault> {
    let (mut s, mut t) = (ask(run, what).await?, String::new());
    s.read_to_string(&mut t).await.map_err(|e| fault(format!("the VM does not answer: {e}")))?;
    Ok(t)
}
/// Sends something large, and gives the answer to it.
pub async fn send(run: &Path, what: &str, from: impl Read + Send + 'static) -> Result<String, Fault> {
    let s = ask(run, what).await?;
    let work = move || -> io::Result<String> {
        let mut s = blocking(s)?;
        // The other side may stop early and say why. That is worth more than "broken pipe".
        let sent = pieces(from, &mut s);
        let mut t = String::new();
        s.read_to_string(&mut t)?;
        if t.is_empty() { sent.map(|()| t) } else { Ok(t) }
    };
    let t = tokio::task::spawn_blocking(work).await.map_err(|e| fault(e.to_string()))?;
    let t = t.map_err(|e| fault(format!("the VM did not take it: {e}")))?;
    match t.strip_prefix("ok\n") {
        Some(t) => Ok(t.to_owned()),
        None => Err(fault(t.trim().strip_prefix("error ").unwrap_or("the VM did not say how it ended"))),
    }
}

pub fn pieces(mut from: impl Read, to: &mut impl Write) -> io::Result<()> {
    let mut b = vec![0; PIECE];
    loop {
        let n = match from.read(&mut b) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            r => r?,
        };
        to.write_all(&(n as u32).to_be_bytes())?;
        to.write_all(&b[..n])?;
        if n == 0 {
            return to.flush();
        }
    }
}
/// Reads what `pieces` has written. A connection that is cut off is an error and never the end.
pub struct Pieces<R> {
    from: R,
    left: usize,
    done: bool,
}
impl<R: Read> Pieces<R> {
    pub fn new(from: R) -> Self {
        Pieces { from, left: 0, done: false }
    }
}
impl<R: Read> Read for Pieces<R> {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        if self.done || b.is_empty() {
            return Ok(0);
        }
        if self.left == 0 {
            let mut l = [0; 4];
            self.from.read_exact(&mut l)?;
            self.left = u32::from_be_bytes(l) as usize;
            if self.left == 0 {
                self.done = true;
                return Ok(0);
            }
        }
        let most = b.len().min(self.left);
        match self.from.read(&mut b[..most])? {
            0 => Err(io::ErrorKind::UnexpectedEof.into()),
            n => {
                self.left -= n;
                Ok(n)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_cut_connection_is_no_end() {
        let all: Vec<u8> = (0..700_000u32).map(|n| n as u8).collect();
        let mut sent = vec![];
        pieces(&all[..], &mut sent).unwrap();
        let mut got = vec![];
        Pieces::new(&sent[..]).read_to_end(&mut got).unwrap();
        assert!(got == all);
        for cut in [sent.len() - 1, sent.len() - 4, 100, 2, 0] {
            assert!(Pieces::new(&sent[..cut]).read_to_end(&mut vec![]).is_err(), "{cut}");
        }
    }
}
