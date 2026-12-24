//! `connect`: a port of this computer that leads to a service or a database of an installation, for one person and
//! for a while.
use crate::{Named, Out, SHORT, advice, ask, show::clean, sockets, unexpected, usage};
use clap::Args;
use kermanich_proto::{
    Fault,
    client::{Input, Reply, Request},
    node::SessionEvent,
    wire,
};
use std::{
    fs,
    net::SocketAddr,
    path::PathBuf,
    time::{Duration, SystemTime},
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::{TcpListener, UnixListener},
    task::JoinSet,
};

#[derive(Args)]
pub struct Connect {
    #[command(flatten)]
    object: Named,
    /// Port of the object. Needed only if it has several.
    #[arg(long)]
    port: Option<u16>,
    /// Port on this computer. Default: the same number, or a free one.
    #[arg(long, value_name = "PORT")]
    local: Option<u16>,
    /// A socket in the file system instead of a port. Only you can open it, and a port is open to every user of
    /// this computer.
    #[arg(long, value_name = "FILE", conflicts_with = "local")]
    socket: Option<PathBuf>,
    /// It ends after this time, such as 30m or 8h. At most 12h.
    #[arg(long = "for", value_name = "TIME", default_value = "8h")]
    time: String,
}

enum Near {
    Port(TcpListener),
    Socket(UnixListener),
}

/// A free port of this computer that leads there, for as long as `all` lives.
pub async fn lead(
    namespace: &str,
    label: &str,
    port: Option<u16>,
    all: &mut JoinSet<()>,
) -> Result<SocketAddr, Fault> {
    let q =
        |look| Request::Connect { namespace: namespace.into(), label: label.into(), port, copy: None, look };
    // Whether there is such a port and one may use it. Better now than in the middle of a test.
    ask(q(true), SHORT).await?;
    let bad = |e: std::io::Error| usage(format!("no free port: {e}"));
    let l = TcpListener::bind(("127.0.0.1", 0)).await.map_err(bad)?;
    let at = l.local_addr().map_err(bad)?;
    let q = q(false);
    all.spawn(async move {
        let mut open = JoinSet::new();
        loop {
            match l.accept().await {
                Ok((s, _)) => drop(open.spawn(one(s, q.clone()))),
                Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
            }
            while open.try_join_next().is_some() {}
        }
    });
    Ok(at)
}

pub async fn run(c: Connect) -> Out {
    let time = kermanich_model::units::duration(&c.time).filter(|t| (1..=12 * 3_600_000).contains(t));
    let time = time.ok_or_else(|| usage(format!("--for {}: a time of at most 12h, such as 30m", c.time)))?;
    let (namespace, label) = c.object.find().await?;
    let ask_for = |look| Request::Connect {
        namespace: namespace.clone(),
        label: label.clone(),
        port: c.port,
        copy: None,
        look,
    };
    // Before anything listens here: the rights, and which port it is.
    let port: u16 = match ask(ask_for(true), SHORT).await? {
        Reply::Text(t) => t.parse().map_err(|_| unexpected())?,
        _ => return Err(unexpected()),
    };
    let (near, at) = match &c.socket {
        Some(p) => {
            let bad = |e: std::io::Error| usage(format!("{}: {e}", p.display()));
            // It is closed to others from its first moment, so that nobody is quicker.
            let before = rustix::process::umask(rustix::fs::Mode::from_raw_mode(0o177));
            let l = UnixListener::bind(p);
            rustix::process::umask(before);
            let l = l.map_err(|e| bad(e).fix("if it is left from an earlier time, delete it"))?;
            (Near::Socket(l), p.display().to_string())
        }
        None => {
            let l = listen(c.local, port).await?;
            let at = l.local_addr().map_err(|e| usage(e.to_string()))?.to_string();
            (Near::Port(l), at)
        }
    };
    println!("{at}");
    eprintln!("This leads to {label}, port {port}. It ends with Ctrl-C, or after {}.", c.time);
    let serve = async {
        loop {
            let q = ask_for(false);
            match &near {
                Near::Port(l) => match l.accept().await {
                    Ok((s, _)) => drop(tokio::spawn(one(s, q))),
                    Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
                },
                Near::Socket(l) => match l.accept().await {
                    Ok((s, _)) => drop(tokio::spawn(one(s, q))),
                    Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
                },
            }
        }
    };
    let over = tokio::select! {
        () = serve => unreachable!("it goes on for ever"),
        () = until(SystemTime::now() + Duration::from_millis(time)) => true,
        _ = tokio::signal::ctrl_c() => false,
    };
    if let Some(p) = &c.socket {
        let _ = fs::remove_file(p);
    }
    if over {
        eprintln!("The time is over.");
    }
    Ok((String::new(), 0))
}
/// By the clock on the wall: a laptop that sleeps does not get more time for it.
async fn until(end: SystemTime) {
    while let Ok(left) = end.duration_since(SystemTime::now()) {
        tokio::time::sleep(left.min(Duration::from_secs(10)) + Duration::from_millis(1)).await;
    }
}
/// The same number is easiest to remember. Somebody else may have it, or it is one of those for root.
async fn listen(wanted: Option<u16>, port: u16) -> Result<TcpListener, Fault> {
    if let Some(p) = wanted {
        return TcpListener::bind(("127.0.0.1", p)).await.map_err(|e| {
            usage(format!("port {p} of this computer: {e}")).fix("leave out --local for a free one")
        });
    }
    match TcpListener::bind(("127.0.0.1", port)).await {
        Ok(l) => Ok(l),
        Err(_) => TcpListener::bind(("127.0.0.1", 0)).await.map_err(|e| usage(format!("no free port: {e}"))),
    }
}
async fn one(s: impl AsyncRead + AsyncWrite + Send + 'static, q: Request) {
    if let Err(f) = pass(s, q).await {
        eprintln!("error: {}", clean(&f.text));
        if !f.fix.is_empty() {
            eprintln!("  next: {}", clean(&f.fix));
        }
    }
}
async fn pass(s: impl AsyncRead + AsyncWrite + Send + 'static, q: Request) -> Result<(), Fault> {
    let (mut say, mut hear) =
        wire::talk::<_, Input, Reply>(&sockets().join("client.sock"), &q).await.map_err(advice)?;
    let (mut r, mut w) = tokio::io::split(s);
    let feed = async {
        let mut b = vec![0; 32 << 10];
        loop {
            let i = match r.read(&mut b).await {
                Ok(n @ 1..) => Input::Bytes(b[..n].to_vec()),
                _ => Input::End,
            };
            let last = matches!(i, Input::End);
            if say.send(&i).await.is_err() || last {
                break;
            }
        }
        // The other side may still have something to say.
        std::future::pending::<()>().await;
    };
    let show = async {
        while let Some(r) = hear.next().await? {
            match r {
                Reply::Session(SessionEvent::Output { bytes, .. }) => {
                    if w.write_all(&bytes).await.is_err() {
                        return Ok(());
                    }
                }
                Reply::Session(SessionEvent::Ended { exit_code: Some(0), .. }) => break,
                Reply::Session(SessionEvent::Ended { why, .. }) => {
                    return Err(Fault::new("Interrupted", why));
                }
                _ => return Err(unexpected()),
            }
        }
        let _ = w.shutdown().await;
        Ok(())
    };
    tokio::select! {
        r = show => r,
        () = feed => unreachable!("it waits for the end"),
    }
}
