//! One more member: the side of the person who has a member already. See `spec4.md`, section 21.
use crate::{Out, cluster::cluster, show::clean, unexpected, usage};
use kermanich_proto::{
    Fault,
    cluster::{AskingView, ClusterReply, ClusterRequest, MemberToken, token_hash},
};
use std::{
    io::{IsTerminal as _, Write as _},
    path::Path,
    time::{Duration, Instant},
};

/// As long as a token.
const PATIENCE: Duration = Duration::from_secs(15 * 60);
/// It writes a few files.
const ARRIVES: Duration = Duration::from_secs(120);

fn root() -> bool {
    rustix::process::geteuid().is_root()
}
async fn asking() -> Result<Vec<AskingView>, Fault> {
    match cluster(ClusterRequest::Asking).await? {
        ClusterReply::Asking(l) => Ok(l),
        _ => Err(unexpected()),
    }
}
/// There may be an election, and the next leader answers a moment later.
pub fn passes(f: &Fault) -> bool {
    ["Interrupted", "NotLeader", "NoLeader", "Timeout", "Unreachable"].contains(&f.code.as_str())
}
/// What `member list` says about machines that are not in yet. Never the code: a person has to read it from the
/// other screen.
pub fn hints(all: &[AskingView]) -> String {
    let one = |a: &AskingView| {
        let (name, at) = (clean(&a.is.name), clean(&a.is.address));
        match (a.accepted, a.done || a.is.receiving.is_empty()) {
            (true, true) => String::new(),
            (true, false) if a.given => format!("{name}: accepted. It gets its keys now\n"),
            (true, false) => format!(
                "{name}: accepted, and its keys have to be given again: sudo kermanich member accept {name} <code>\n"
            ),
            _ => format!(
                "{name}: asks to join as {at}: sudo kermanich member accept {name} <the code that its screen shows>\n"
            ),
        }
    };
    all.iter().map(one).collect()
}

/// After the token was made: shows the command, and waits for the machine if a person is here who has the keys.
pub async fn add(token: &str) -> Out {
    let t = MemberToken::read(token).ok_or_else(unexpected)?;
    let name = clean(&t.name);
    let command = format!(
        "Run this on {name} within 15 minutes. It installs everything and then shows a code:\n\n  \
         sudo kermanich setup --join {token}\n\n"
    );
    if !t.asks {
        // The program is newer than the core.
        return Ok((
            format!(
                "Write the keys with `sudo kermanich member kit <file>` and carry the file over. Then run this on \
                 {name} within 15 minutes:\n\n  sudo kermanich setup --kit <file> --address <its address> --join \
                 {token}\n"
            ),
            0,
        ));
    }
    let here = root() && Path::new("/etc/openbao/members.key").exists() && std::io::stdin().is_terminal();
    if !here {
        return Ok((
            format!("{command}Then, on a member:\n\n  sudo kermanich member accept {name} <the code>\n"),
            0,
        ));
    }
    eprintln!(
        "{command}Waiting for {name}. If you stop here: sudo kermanich member accept {name} <the code>"
    );
    let (hash, end) = (token_hash(&t.secret), Instant::now() + PATIENCE);
    let a = loop {
        match asking().await {
            Ok(l) => {
                if let Some(a) = l.into_iter().find(|a| a.token == hash) {
                    break a;
                }
            }
            Err(f) if passes(&f) => {}
            Err(f) => return Err(f),
        }
        if Instant::now() > end {
            return Err(Fault::new("Late", format!("{name} did not ask within 15 minutes"))
                .fix(format!("look at its screen, and then: kermanich member add {name}")));
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    };
    let who = format!("{name} asks to join as {}.", clean(&a.is.address));
    let again = format!("sudo kermanich member accept {name} <the code>");
    typed(&name, &who, &again, async |code| accept(&name, &code).await).await
}
/// Lets a person type the code of another screen, at most three times.
async fn typed(name: &str, who: &str, again: &str, take: impl AsyncFn(String) -> Out) -> Out {
    for left in (0..3).rev() {
        eprint!("\n{who}\nType the code that the screen of {name} shows: ");
        let _ = std::io::stderr().flush();
        let mut typed = String::new();
        let n = std::io::stdin().read_line(&mut typed).map_err(|e| usage(e.to_string()))?;
        if n == 0 {
            break;
        }
        match take(typed.trim().to_owned()).await {
            Err(f) if f.code == "WrongCode" && left > 0 => eprintln!("{}: {}", f.text, f.fix),
            r => return r,
        }
    }
    Err(usage("nobody was let in").fix(again))
}
/// The same for a machine that only runs programs. It gets no keys, so nobody has to be root here.
pub async fn add_node(name: &str, token: &str) -> Out {
    let name = clean(name);
    let command = format!(
        "Run this on {name} within 15 minutes. It installs everything and then shows a code:\n\n  \
         sudo kermanich setup --join {token}\n\n"
    );
    let again = format!("kermanich node accept {name} <the code>");
    if !std::io::stdin().is_terminal() {
        return Ok((format!("{command}Then, here:\n\n  {again}\n"), 0));
    }
    eprintln!("{command}Waiting for {name}. If you stop here: {again}");
    let end = Instant::now() + PATIENCE;
    let is = async |state: &str| -> Result<bool, Fault> {
        match cluster(ClusterRequest::Nodes).await {
            Ok(ClusterReply::Nodes(l)) => Ok(l.iter().any(|n| n.name == name && n.state == state)),
            Ok(_) => Err(unexpected()),
            Err(f) if passes(&f) => Ok(false),
            Err(f) => Err(f),
        }
    };
    while !is("joining").await? {
        if Instant::now() > end {
            return Err(Fault::new("Late", format!("{name} did not ask within 15 minutes"))
                .fix(format!("look at its screen, and then: kermanich node add {name}")));
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    typed(&name, &format!("{name} asks to join."), &again, async |code| {
        let q = ClusterRequest::AcceptNode { name: name.clone(), fingerprint: code };
        match cluster(q).await {
            // A core from before knows only the whole key.
            Err(f) if f.code == "WrongKey" => {
                Err(Fault::new("OldCore", "the core is older than this program")
                    .fix(format!("kermanich node accept {name} <the key that its screen shows>")))
            }
            r => r.map(|_| (format!("{name} is taken in and starts its agent: kermanich node list\n"), 0)),
        }
    })
    .await
}

/// Encrypts the keys for the machine with this code, and stays until it has them.
pub async fn accept(name: &str, code: &str) -> Out {
    let find = async || -> Result<AskingView, Fault> {
        asking().await?.into_iter().find(|a| a.is.name == name).ok_or_else(|| {
            Fault::new("NotFound", format!("no machine asks to be the member {name}")).fix(format!(
                "run on the new machine what `kermanich member add {name}` has printed. If it said that two \
                 machines have used the token, make a new one"
            ))
        })
    };
    let a = find().await?;
    // A machine with the keys, from a file. It only has to be accepted.
    let needs = !a.is.receiving.is_empty();
    let give = async || -> Result<(), Fault> {
        let keys = match needs {
            true if !root() => {
                return Err(usage("only root can read the keys that a new member needs")
                    .fix(format!("sudo kermanich member accept {name} <code>, on a member")));
            }
            true => {
                Some(Box::new(kermanich_setup::handing::seal(&a, code, &kermanich_setup::handing::own_keys)?))
            }
            false => None,
        };
        let q = ClusterRequest::AcceptMember { name: name.into(), code: code.trim().into(), keys };
        cluster(q).await.map(drop)
    };
    if !a.done {
        give().await?;
    }
    let end = Instant::now() + ARRIVES;
    while needs && Instant::now() < end {
        match find().await {
            Ok(now) if now.token != a.token => break,
            Ok(now) if now.done => {
                let text = format!(
                    "{} has the keys and starts its programs. Then it catches up: kermanich member list\n",
                    clean(name)
                );
                return Ok((text, 0));
            }
            // Another member leads since then, and it does not have them.
            Ok(now) if now.accepted && !now.given => give().await?,
            Ok(_) => {}
            Err(f) if passes(&f) => {}
            Err(f) => return Err(f),
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    match needs {
        false => Ok((format!("{} is accepted: kermanich member list\n", clean(name)), 0)),
        true => Err(Fault::new("Late", format!("{name} is accepted and has not taken its keys yet")).fix(
            "look at its screen. If its setup has ended, run the same command there again, and then this one here",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kermanich_proto::{cluster::Newcomer, tls::SecretKey};

    #[test]
    fn nobody_reads_the_code_here() {
        let is = Newcomer {
            name: "m2".into(),
            address: "192.0.2.12:14611".into(),
            key: SecretKey::fresh().public(),
            node: None,
            receiving: vec![1; 32],
            program: Default::default(),
        };
        let (accepted, given, done) = (false, false, false);
        let a = AskingView { is, token: "t".into(), installation: "home".into(), accepted, given, done };
        let code = a.is.code("home", "t");
        let all = [
            a.clone(),
            AskingView { accepted: true, ..a.clone() },
            AskingView { accepted: true, given: true, ..a.clone() },
            AskingView { accepted: true, done: true, ..a.clone() },
        ];
        let said: Vec<String> = all.iter().map(|a| hints(std::slice::from_ref(a))).collect();
        assert!(said.iter().all(|t| !t.contains(&code[..4])), "{said:?}");
        assert!(said[0].contains("192.0.2.12") && said[0].contains("member accept m2"), "{said:?}");
        assert!(said[1].contains("again") && said[2].contains("now") && said[3].is_empty(), "{said:?}");
    }
}
