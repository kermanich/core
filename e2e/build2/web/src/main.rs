//! `web <how>`: answers HTTP with the content of `VERSION`.
//! `good`, or one of five bad versions: `broken` ends at once, `errors` fails every third request,
//! `slow` takes three seconds, `dies` ends after 25 s, `deaf` is ready and then answers nothing.
use std::{
    env,
    io::{BufRead, BufReader, Write},
    net::{TcpListener, TcpStream},
    sync::atomic::{AtomicU64, Ordering::Relaxed},
    thread,
    time::{Duration, Instant},
};

static COUNT: AtomicU64 = AtomicU64::new(0);

fn talk(s: TcpStream, how: &str, version: &str, begun: Instant) -> std::io::Result<()> {
    s.set_nodelay(true)?;
    let mut out = s.try_clone()?;
    let mut lines = BufReader::new(s);
    loop {
        let mut first = String::new();
        if lines.read_line(&mut first)? == 0 {
            return Ok(());
        }
        loop {
            let mut h = String::new();
            if lines.read_line(&mut h)? == 0 || h.trim().is_empty() {
                break;
            }
        }
        // The check of the platform is always answered: these versions look healthy from outside.
        let check = first.contains(" /ready ");
        let mut code = 200;
        if !check {
            match how {
                "errors" if COUNT.fetch_add(1, Relaxed) % 3 == 0 => code = 500,
                "slow" => thread::sleep(Duration::from_secs(3)),
                "deaf" if begun.elapsed() > Duration::from_secs(2) => return Ok(()),
                _ => {}
            }
        }
        let body = format!("{version}\n");
        write!(out, "HTTP/1.1 {code} X\r\ncontent-length: {}\r\n\r\n{body}", body.len())?;
    }
}
fn main() {
    let how = env::args().nth(1).unwrap_or_default();
    let version = env::var("VERSION").unwrap_or_default();
    if how == "broken" {
        eprintln!("this version is broken on purpose");
        std::process::exit(1);
    }
    let begun = Instant::now();
    if how == "dies" {
        thread::spawn(|| {
            thread::sleep(Duration::from_secs(25));
            eprintln!("this version dies on purpose");
            std::process::exit(3);
        });
    }
    let l = TcpListener::bind("0.0.0.0:8080").expect("the port is free");
    for s in l.incoming().flatten() {
        let (how, version) = (how.clone(), version.clone());
        thread::spawn(move || drop(talk(s, &how, &version, begun)));
    }
}
