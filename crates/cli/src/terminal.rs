//! `kermanich exec -it`: this terminal becomes that of a program in a copy.
use crate::{Out, advice, clean, unexpected, usage};
use kermanich_proto::{
    client::{Input, Reply, Request},
    node::{SessionEvent, Size},
    wire,
};
use rustix::termios::{OptionalActions, Termios, tcgetattr, tcgetwinsize, tcsetattr};
use std::io::{self, IsTerminal, Read, Write};
use std::path::Path;
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::mpsc;

/// Every key goes to the program while this lives, also Ctrl-C.
struct Raw(Termios);
impl Raw {
    fn new() -> io::Result<Raw> {
        let old = tcgetattr(io::stdin())?;
        let mut t = old.clone();
        t.make_raw();
        tcsetattr(io::stdin(), OptionalActions::Now, &t)?;
        Ok(Raw(old))
    }
}
impl Drop for Raw {
    fn drop(&mut self) {
        let _ = tcsetattr(io::stdin(), OptionalActions::Now, &self.0);
    }
}
fn size() -> Size {
    tcgetwinsize(io::stdin()).map_or(Size { rows: 24, cols: 80 }, |s| Size { rows: s.ws_row, cols: s.ws_col })
}

pub async fn talk(socket: &Path, exec: impl FnOnce(Size) -> Request) -> Out {
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return Err(usage("this is no terminal").fix("leave out `-t`"));
    }
    let (mut say, mut hear) = wire::talk::<_, Input, Reply>(socket, &exec(size())).await.map_err(advice)?;
    let bad = |e: io::Error| usage(format!("terminal: {e}"));
    let mut resized = signal(SignalKind::window_change()).map_err(bad)?;
    // A thread, because a read from a terminal cannot be broken off. It ends with the program.
    let (to, mut typed) = mpsc::channel(16);
    std::thread::spawn(move || {
        let mut b = [0; 4096];
        while let Ok(n @ 1..) = io::stdin().read(&mut b) {
            if to.blocking_send(b[..n].to_vec()).is_err() {
                return;
            }
        }
    });
    let raw = Raw::new().map_err(bad)?;
    let feed = async {
        loop {
            let i = tokio::select! {
                Some(b) = typed.recv() => Input::Bytes(b),
                _ = resized.recv() => Input::Size(size()),
            };
            if say.send(&i).await.is_err() {
                break;
            }
        }
        std::future::pending::<()>().await;
    };
    let show = async {
        while let Some(r) = hear.next().await? {
            match r {
                Reply::Session(SessionEvent::Output { bytes, .. }) => {
                    let mut out = io::stdout();
                    if out.write_all(&bytes).and_then(|()| out.flush()).is_err() {
                        break;
                    }
                }
                Reply::Session(SessionEvent::Ended { exit_code, why }) => return Ok((exit_code, why)),
                _ => return Err(unexpected()),
            }
        }
        Ok((None, "the connection ended".into()))
    };
    let end = tokio::select! {
        e = show => e,
        () = feed => unreachable!("it waits for the end"),
    };
    drop(raw);
    let (code, why) = end?;
    if !why.is_empty() {
        eprintln!("{}", clean(&why));
    }
    Ok((String::new(), code.map_or(1, |c| c.clamp(0, 255) as u8)))
}
