//! Sends one message over SMTP, to one server that a person named.
//!
//! Prior art: Alertmanager `448acfea2e7a`, `notify/email/email.go`. As there: TLS from the first byte on
//! port 465, STARTTLS everywhere else, and no message without it. Different: there is no switch to do without
//! TLS, except on this machine itself, and what the server says is never passed on, only its number.
use crate::http::over_tls;
use base64::{Engine, prelude::BASE64_STANDARD};
use kermanich_proto::secrets::Hidden;
use std::{fmt::Write as _, net::IpAddr, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader},
    net::TcpStream,
    time::timeout,
};

pub struct Mail {
    /// `smtp.example.com:587`
    pub server: String,
    pub from: String,
    pub to: Vec<String>,
    pub login: Option<(String, Hidden)>,
    /// The same for a message that is sent again.
    pub id: String,
    pub subject: String,
    pub text: String,
    /// Milliseconds since 1970.
    pub at: u64,
}
const PATIENCE: Duration = Duration::from_secs(30);
/// Longer answers are a mistake, or not meant well.
const LONG: u64 = 64 << 10;

/// Only what stands between `<` and `>`, and nothing that could end the line there.
pub fn address(a: &str) -> Option<&str> {
    if a.contains(char::is_control) {
        return None;
    }
    let inner = a.trim().strip_suffix('>').and_then(|x| x.rsplit_once('<')).map_or(a.trim(), |x| x.1);
    let odd = |c: char| c.is_control() || c.is_whitespace() || !c.is_ascii() || "<>,;:\"()".contains(c);
    let (name, host) = inner.rsplit_once('@')?;
    (!name.is_empty() && !host.is_empty() && !inner.contains(odd)).then_some(inner)
}
/// Host and port.
pub fn server(s: &str) -> Option<(&str, u16)> {
    let (host, port) = s.rsplit_once(':')?;
    let odd = |c: char| !(c.is_ascii_alphanumeric() || ".-".contains(c));
    let port = port.parse().ok().filter(|p| *p > 0)?;
    (!host.is_empty() && !host.contains(odd)).then_some((host, port))
}

struct Talk<S>(BufReader<S>);
impl<S: AsyncRead + AsyncWrite + Unpin> Talk<S> {
    /// Number and lines.
    async fn hear(&mut self) -> Result<(u16, String), String> {
        let (mut all, mut left) = (String::new(), LONG);
        loop {
            let mut line = vec![];
            let n = (&mut self.0).take(left).read_until(b'\n', &mut line).await;
            let n = n.map_err(|e| format!("the connection broke: {e}"))?;
            left -= n as u64;
            if n == 0 || line.last() != Some(&b'\n') {
                return Err("the server ended the connection".into());
            }
            let line = String::from_utf8_lossy(&line);
            let number =
                line.get(..3).and_then(|n| n.parse().ok()).ok_or("the server does not speak SMTP")?;
            all.push_str(line.get(4..).unwrap_or_default());
            if line.as_bytes().get(3) != Some(&b'-') {
                return Ok((number, all));
            }
        }
    }
    async fn say(&mut self, line: &[u8]) -> Result<(), String> {
        let s = self.0.get_mut();
        let all = async {
            s.write_all(line).await?;
            s.write_all(b"\r\n").await?;
            s.flush().await
        };
        all.await.map_err(|e| format!("the connection broke: {e}"))
    }
    /// `step` is what people read when the server refuses.
    async fn ask(&mut self, line: &[u8], good: u16, step: &str) -> Result<String, String> {
        self.say(line).await?;
        self.expect(good, step).await
    }
    async fn expect(&mut self, good: u16, step: &str) -> Result<String, String> {
        match self.hear().await? {
            (n, t) if n / 100 == good => Ok(t),
            (n, _) => Err(format!("the mail server refuses {step} with {n}")),
        }
    }
    async fn hello(&mut self) -> Result<String, String> {
        // The name of this machine is nobody's business, and an address literal is allowed instead.
        Ok(self.ask(b"EHLO [127.0.0.1]", 2, "to talk").await?.to_uppercase())
    }
    async fn deliver(&mut self, m: &Mail, can: &str) -> Result<(), String> {
        if let Some((user, password)) = &m.login {
            let ways = can.lines().find_map(|l| l.strip_prefix("AUTH ")).unwrap_or_default().to_owned();
            let has = |w: &str| ways.split_whitespace().any(|x| x == w);
            let encode = |b: &[u8]| Hidden::new(BASE64_STANDARD.encode(b).into_bytes());
            if has("PLAIN") {
                let mut all = format!("\0{user}\0").into_bytes();
                all.extend(password.reveal());
                let all = Hidden::new(all);
                let line = Hidden::new([b"AUTH PLAIN ", encode(all.reveal()).reveal()].concat());
                self.ask(line.reveal(), 2, "the login").await?;
            } else if has("LOGIN") {
                self.ask(b"AUTH LOGIN", 3, "the login").await?;
                self.ask(encode(user.as_bytes()).reveal(), 3, "the login").await?;
                self.ask(encode(password.reveal()).reveal(), 2, "the login").await?;
            } else {
                return Err("the mail server offers neither PLAIN nor LOGIN".into());
            }
        }
        let bad = || "an address is not one that mail takes".to_owned();
        let from = address(&m.from).ok_or_else(bad)?;
        self.ask(format!("MAIL FROM:<{from}>").as_bytes(), 2, "the sender").await?;
        for to in &m.to {
            let to = address(to).ok_or_else(bad)?;
            self.ask(format!("RCPT TO:<{to}>").as_bytes(), 2, "a recipient").await?;
        }
        self.ask(b"DATA", 3, "the message").await?;
        self.ask(&written(m), 2, "the message").await?;
        // It is delivered. Whether the end is polite does not matter.
        let _ = self.say(b"QUIT").await;
        Ok(())
    }
}
/// Base64, so no line can be too long, end the message, or look like a header.
fn written(m: &Mail) -> Vec<u8> {
    let plain = |s: &str| s.chars().filter(|c| !c.is_control()).collect::<String>();
    let word = |s: &str| {
        // A word may have 75 characters, and must not cut a letter.
        let (mut out, mut part) = (vec![], String::new());
        for c in plain(s).chars() {
            if part.len() + c.len_utf8() > 42 {
                out.push(std::mem::take(&mut part));
            }
            part.push(c);
        }
        out.push(part);
        let one = |p: &String| format!("=?utf-8?B?{}?=", BASE64_STANDARD.encode(p));
        out.iter().map(one).collect::<Vec<_>>().join("\r\n ")
    };
    let at = jiff::Timestamp::from_millisecond(m.at as i64).unwrap_or_default();
    let date = jiff::fmt::rfc2822::to_string(&at.to_zoned(jiff::tz::TimeZone::UTC)).unwrap_or_default();
    let host = address(&m.from).and_then(|a| a.rsplit_once('@')).map_or("kermanich", |a| a.1);
    let mut o = String::new();
    let _ = write!(
        o,
        "Date: {date}\r\nFrom: <{}>\r\nTo: {}\r\nMessage-ID: <{}@{host}>\r\nSubject: {}\r\n\
         Auto-Submitted: auto-generated\r\nMIME-Version: 1.0\r\nContent-Type: text/plain; charset=utf-8\r\n\
         Content-Transfer-Encoding: base64\r\n\r\n",
        address(&m.from).unwrap_or_default(),
        m.to.iter().filter_map(|a| address(a)).map(|a| format!("<{a}>")).collect::<Vec<_>>().join(",\r\n "),
        plain(&m.id),
        word(&m.subject),
    );
    let text = BASE64_STANDARD.encode(m.text.replace('\n', "\r\n"));
    for l in text.as_bytes().chunks(76) {
        o.push_str(std::str::from_utf8(l).unwrap_or_default());
        o.push_str("\r\n");
    }
    o.push('.');
    o.into_bytes()
}

pub async fn send(m: &Mail) -> Result<(), String> {
    let (host, port) = server(&m.server).ok_or("the mail server is not written as host:port")?;
    let work = async {
        let s = TcpStream::connect((host, port)).await.map_err(|e| format!("cannot be reached: {e}"))?;
        if port == 465 {
            let mut t = Talk(BufReader::new(over_tls(host, s).await?));
            t.expect(2, "to talk").await?;
            let can = t.hello().await?;
            return t.deliver(m, &can).await;
        }
        let mut t = Talk(BufReader::new(s));
        t.expect(2, "to talk").await?;
        let can = t.hello().await?;
        if can.lines().any(|l| l.trim() == "STARTTLS") {
            t.ask(b"STARTTLS", 2, "a safe connection").await?;
            // Whatever came before the safe connection began is not from the server that we want.
            if !t.0.buffer().is_empty() {
                return Err("the mail server mixes safe and unsafe".into());
            }
            let mut t = Talk(BufReader::new(over_tls(host, t.0.into_inner()).await?));
            let can = t.hello().await?;
            return t.deliver(m, &can).await;
        }
        if !host.parse().is_ok_and(|a: IpAddr| a.is_loopback()) {
            return Err("the mail server offers no safe connection, and nothing was sent".into());
        }
        t.deliver(m, &can).await
    };
    timeout(PATIENCE, work).await.map_err(|_| "no answer in time".to_owned())?
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    fn mail(server: String) -> Mail {
        Mail {
            server,
            from: "Kermanich <kermanich@example.com>".into(),
            to: vec!["ann@example.com".into(), "Bob <bob@example.com>".into()],
            login: Some(("user".into(), Hidden::new(b"pass word".to_vec()))),
            id: "a1".into(),
            subject: "2 alerts: größer\r\nBcc: eve@example.com".into(),
            text: "first\n.\nQUIT\n".into(),
            at: 1_770_000_000_000,
        }
    }
    /// Answers each line, and gives back what it heard.
    async fn server_that(
        answers: Vec<(&'static str, &'static str)>,
    ) -> (String, tokio::task::JoinHandle<Vec<String>>) {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = l.local_addr().unwrap().to_string();
        let work = tokio::spawn(async move {
            let (s, _) = l.accept().await.unwrap();
            let mut s = BufReader::new(s);
            s.get_mut().write_all(b"220 hello\r\n").await.unwrap();
            let (mut heard, mut data) = (vec![], false);
            loop {
                let mut line = String::new();
                if s.read_line(&mut line).await.unwrap_or(0) == 0 {
                    return heard;
                }
                let line = line.trim_end().to_owned();
                heard.push(line.clone());
                if data && line != "." {
                    continue;
                }
                let word = if data { "." } else { line.split([' ', ':']).next().unwrap() };
                let a = answers.iter().find(|a| a.0 == word).map_or("250 ok", |a| a.1);
                data = a.starts_with("354");
                s.get_mut().write_all(format!("{a}\r\n").as_bytes()).await.unwrap();
            }
        });
        (at, work)
    }
    const GOOD: [(&str, &str); 3] =
        [("EHLO", "250-me\r\n250-AUTH LOGIN PLAIN\r\n250 8BITMIME"), ("AUTH", "235 in"), ("DATA", "354 go")];

    #[tokio::test]
    async fn a_message_arrives_as_it_was_written() {
        let (at, heard) = server_that(GOOD.to_vec()).await;
        send(&mail(at)).await.unwrap();
        let heard = heard.await.unwrap();
        let all = heard.join("\n");
        assert!(all.contains(
            "MAIL FROM:<kermanich@example.com>\nRCPT TO:<ann@example.com>\nRCPT TO:<bob@example.com>"
        ));
        assert!(all.contains("Message-ID: <a1@example.com>"), "{all}");
        assert!(!all.to_lowercase().contains("bcc:"), "a subject adds no header: {all}");
        let body = heard.iter().skip_while(|l| !l.is_empty()).skip(1).take_while(|l| *l != ".");
        let body = BASE64_STANDARD.decode(body.cloned().collect::<String>()).unwrap();
        assert_eq!(body, b"first\r\n.\r\nQUIT\r\n");
        let login = heard.iter().find_map(|l| l.strip_prefix("AUTH PLAIN ")).unwrap();
        assert_eq!(BASE64_STANDARD.decode(login).unwrap(), b"\0user\0pass word");
        assert_eq!(heard.last().unwrap(), "QUIT");
    }
    #[tokio::test]
    async fn a_refusal_says_the_step_and_nothing_of_the_server() {
        for (word, says) in
            [("AUTH", "the login with 535"), ("RCPT", "a recipient with 535"), (".", "the message with 535")]
        {
            let mut answers = GOOD.to_vec();
            answers.retain(|a| a.0 != word);
            answers.push((word, "535 ann@example.com is not known here"));
            let (at, _heard) = server_that(answers).await;
            let e = send(&mail(at)).await.unwrap_err();
            assert!(e.ends_with(says), "{e}");
        }
        let (at, _heard) = server_that(vec![("EHLO", "250 me")]).await;
        assert!(send(&mail(at)).await.unwrap_err().contains("neither PLAIN nor LOGIN"));
    }
    #[test]
    fn addresses() {
        assert_eq!(address("Ann <ann@example.com>"), Some("ann@example.com"));
        for bad in ["ann", "@b", "a@", "a b@c", "a@b\r\nRCPT TO:<x@y>", "a@b,c@d", "<a@b> <c@d", ""] {
            assert_eq!(address(bad), None, "{bad}");
        }
        assert_eq!(server("smtp.example.com:587"), Some(("smtp.example.com", 587)));
        for bad in ["smtp.example.com", "x:0", ":25", "a b:25", "x:99999"] {
            assert_eq!(server(bad), None, "{bad}");
        }
    }
}
