//! `shop serve` answers HTTP, `shop migrate` prepares the database, `shop broken` exits at once.
use std::{env, sync::Arc, time::Duration};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::{net::TcpListener, sync::Mutex, time::timeout};
use tokio_postgres::{Client, NoTls};

type Error = Box<dyn std::error::Error + Send + Sync>;

async fn connect() -> Result<Client, Error> {
    let v = |k: &str| env::var(k).map_err(|_| format!("{k} is not set"));
    let mut c = tokio_postgres::Config::new();
    c.host(v("DB_HOST")?).port(v("DB_PORT")?.parse()?).dbname(v("DB_DATABASE")?);
    c.user(v("DB_USERNAME")?).password(v("DB_PASSWORD")?).connect_timeout(Duration::from_secs(3));
    let (client, connection) = c.connect(NoTls).await?;
    tokio::spawn(connection);
    Ok(client)
}

struct Shop {
    db: Mutex<Option<Arc<Client>>>,
}
impl Shop {
    async fn db(&self) -> Result<Arc<Client>, Error> {
        let mut d = self.db.lock().await;
        if let Some(c) = d.as_ref().filter(|c| !c.is_closed()) {
            return Ok(c.clone());
        }
        let c = Arc::new(connect().await?);
        *d = Some(c.clone());
        Ok(c)
    }
    async fn answer(&self, method: &str, path: &str, body: &[u8]) -> Result<(u16, String), Error> {
        Ok(match (method, path) {
            ("GET", "/ready" | "/") => (200, "shop\n".into()),
            ("GET", "/config") => (200, std::fs::read_to_string("/etc/shop/switches.yaml")?),
            // Proves that the secret arrived without showing it.
            ("GET", "/secret") => (200, format!("{}\n", env::var("SESSION_KEY")?.len() >= 16)),
            ("GET", "/host") => (200, format!("{}\n", env::var("COPY").unwrap_or_default())),
            ("GET", "/orders") => {
                let sql = "SELECT count(*), coalesce(max(item), '') FROM orders";
                let r = self.db().await?.query_one(sql, &[]).await?;
                (200, format!("{} {}\n", r.get::<_, i64>(0), r.get::<_, String>(1)))
            }
            ("POST", "/orders") => {
                let item = String::from_utf8_lossy(body).trim().to_owned();
                self.db().await?.execute("INSERT INTO orders (item) VALUES ($1)", &[&item]).await?;
                (201, "stored\n".into())
            }
            ("POST", "/uploads") => {
                std::fs::write("/data/upload", body)?;
                std::fs::File::open("/data/upload")?.sync_all()?;
                (201, "written\n".into())
            }
            ("GET", "/uploads") => (200, std::fs::read_to_string("/data/upload")?),
            _ => (404, "not found\n".into()),
        })
    }
    async fn connection(&self, s: tokio::net::TcpStream) -> Result<(), Error> {
        let mut s = BufReader::new(s);
        loop {
            let mut line = String::new();
            if s.read_line(&mut line).await? == 0 {
                return Ok(());
            }
            let mut first = line.split_whitespace();
            let (method, path) =
                (first.next().unwrap_or("").to_owned(), first.next().unwrap_or("").to_owned());
            let (mut length, mut close) = (0usize, false);
            loop {
                let mut h = String::new();
                s.read_line(&mut h).await?;
                let h = h.trim().to_ascii_lowercase();
                match h.split_once(':') {
                    Some(("content-length", v)) => length = v.trim().parse()?,
                    Some(("connection", v)) => close = v.trim() == "close",
                    Some(_) => {}
                    None => break,
                }
            }
            let mut body = vec![0; length.min(1 << 20)];
            s.read_exact(&mut body).await?;
            let (code, text) = match timeout(Duration::from_secs(5), self.answer(&method, &path, &body)).await
            {
                Ok(Ok(x)) => x,
                Ok(Err(e)) => (503, format!("{e}\n")),
                Err(_) => (504, "too slow\n".into()),
            };
            let head = format!("HTTP/1.1 {code} X\r\ncontent-length: {}\r\n\r\n", text.len());
            s.get_mut().write_all((head + &text).as_bytes()).await?;
            if close {
                return Ok(());
            }
        }
    }
}

/// Takes everything that it can get: all CPUs, its memory up to the limit, and the disk.
fn hog() {
    use std::{hint::black_box, io::Write as _, thread};
    for _ in 0..8 {
        thread::spawn(|| (0u64..).for_each(|n| _ = black_box(n)));
    }
    thread::spawn(|| {
        for n in 0u64.. {
            let Ok(mut f) = std::fs::File::create(format!("/tmp/{n}")) else {
                thread::sleep(Duration::from_millis(100));
                continue;
            };
            while f.write_all(&[7; 1 << 20]).and_then(|()| f.sync_data()).is_ok() {}
        }
    });
    // Just below its own limit, so that it lives and keeps it. Together they press on the machine.
    let limit = std::fs::read_to_string("/sys/fs/cgroup/memory.max")
        .ok()
        .and_then(|m| m.trim().parse::<usize>().ok());
    let most = limit.map_or(usize::MAX, |l| (l >> 20).saturating_sub(24));
    let mut all: Vec<Vec<u8>> = vec![];
    loop {
        if all.len() < most {
            all.push(vec![all.len() as u8 | 1; 1 << 20]);
        }
        // Not zeros, and touched again and again, so that it stays in memory.
        for (i, m) in all.iter_mut().enumerate() {
            let at = (i * 4096) % m.len();
            m[at] ^= 2;
            black_box(&m[0]);
        }
        thread::sleep(Duration::from_millis(20));
    }
}

#[tokio::main]
async fn main() -> Result<(), Error> {
    match env::args().nth(1).as_deref() {
        Some("serve") => {}
        Some("migrate") => {
            let sql = "CREATE TABLE IF NOT EXISTS orders (id bigserial PRIMARY KEY, item text NOT NULL)";
            connect().await?.batch_execute(sql).await?;
            println!("migrated");
            return Ok(());
        }
        Some("hog") => return Ok(hog()),
        _ => return Err("this version is broken on purpose".into()),
    }
    let shop = Arc::new(Shop { db: Mutex::new(None) });
    let l = TcpListener::bind("0.0.0.0:8080").await?;
    println!("listening");
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    loop {
        tokio::select! {
            s = l.accept() => {
                let (s, _) = s?;
                let shop = shop.clone();
                tokio::spawn(async move { let _ = shop.connection(s).await; });
            }
            // Finish open requests, then leave.
            _ = term.recv() => {
                println!("leaving");
                tokio::time::sleep(Duration::from_secs(2)).await;
                return Ok(());
            }
        }
    }
}
