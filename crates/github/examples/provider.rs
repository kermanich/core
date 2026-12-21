//! A sign-in provider on 127.0.0.1 for trying things out. It asks nobody who they are. Not part of the product.
//! provider <port> <client ID> <redirect address> <claims as JSON>. The client secret comes from standard input.
use kermanich_github::provider::Provider;
use std::{
    io::{BufRead, Read, Write},
    net::TcpListener,
    time::SystemTime,
};

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let [port, client, back, claims] = &a[..] else { panic!("provider <port> <client> <redirect> <claims>") };
    let mut secret = String::new();
    std::io::stdin().read_line(&mut secret).unwrap();
    let p = Provider::new(&format!("http://127.0.0.1:{port}"), client, secret.trim(), back);
    p.s.lock().unwrap().person = serde_json::from_str(claims).unwrap();
    let l = TcpListener::bind(("127.0.0.1", port.parse().unwrap())).unwrap();
    for s in l.incoming() {
        let Ok(mut s) = s else { continue };
        let mut r = std::io::BufReader::new(s.try_clone().unwrap());
        let (mut first, mut login, mut long) = (String::new(), String::new(), 0);
        if r.read_line(&mut first).is_err() {
            continue;
        }
        loop {
            let mut line = String::new();
            if r.read_line(&mut line).is_err() || line.trim().is_empty() {
                break;
            }
            let Some((k, v)) = line.trim().split_once(": ") else { continue };
            match k.to_ascii_lowercase().as_str() {
                "authorization" => login = v.into(),
                "content-length" => long = v.parse().unwrap_or(0),
                _ => {}
            }
        }
        let mut body = vec![0; long];
        let _ = r.read_exact(&mut body);
        let now = SystemTime::UNIX_EPOCH.elapsed().unwrap().as_secs();
        let url = first.split(' ').nth(1).unwrap_or("/");
        let answer = p.answer(now, url, &login, &String::from_utf8_lossy(&body));
        let to = answer.to.map(|t| format!("Location: {t}\r\n")).unwrap_or_default();
        let _ = write!(
            s,
            "HTTP/1.1 {} x\r\nContent-Type: application/json\r\n{to}Content-Length: {}\r\nConnection: close\r\n\r\n",
            answer.status,
            answer.body.len()
        );
        let _ = s.write_all(&answer.body);
    }
}
