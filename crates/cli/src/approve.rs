//! Signing a loss. What a person sees here is decoded from the very bytes that are signed, so a core
//! that lies can only show the truth.
use crate::{
    Out, SHORT, ask,
    show::{clean, time},
    unexpected, usage,
};
use base64::{Engine, prelude::BASE64_URL_SAFE_NO_PAD as BASE64};
use kermanich_proto::{
    Fault,
    approval::{Approver, Content, NAMESPACE},
    client::{Reply, Request},
};
use std::{
    io::{self, IsTerminal, Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

#[derive(clap::Args)]
pub struct Approve {
    #[arg(required = true)]
    operations: Vec<String>,
    /// Key to sign with. A `.pub` file uses the key in ssh-agent. Default: ~/.ssh/id_ed25519_sk.
    #[arg(short, long)]
    key: Option<PathBuf>,
    /// Print what has to be signed, for `kermanich sign` on the machine with the key.
    #[arg(long, conflicts_with_all = ["key", "content"])]
    pub print: bool,
    /// What was signed elsewhere, as `--print` gave it. The signature comes from standard input.
    #[arg(long)]
    content: Option<String>,
    /// Do not ask before signing.
    #[arg(long)]
    yes: bool,
}
#[derive(clap::Args)]
pub struct Sign {
    /// What `kermanich approve --print` or the web console gave.
    content: String,
    #[arg(short, long)]
    key: Option<PathBuf>,
    #[arg(long)]
    yes: bool,
}
#[derive(clap::Subcommand)]
pub enum ApproverCommand {
    /// Everybody who may approve losses, and where.
    List,
    /// Let somebody approve losses. The first one needs root, later ones need signatures.
    Add {
        name: String,
        /// Their public key, such as id_ed25519_sk.pub.
        key: PathBuf,
        /// Where they may approve. Can be repeated. Default: everywhere.
        #[arg(short, long = "namespace")]
        namespaces: Vec<String>,
        /// Accept a key that is only a file. Whoever copies the file can sign.
        #[arg(long)]
        software: bool,
    },
    /// They approve nothing any more. Needs signatures, like `add`.
    Remove { name: String },
}

fn done(r: Reply) -> Result<String, Fault> {
    match r {
        Reply::Done(t) => Ok(clean(&t) + "\n"),
        _ => Err(unexpected()),
    }
}
/// Signed content names its operation. Whoever typed another one means something else.
fn belongs(content: &[u8], typed: &[String]) -> Result<(), Fault> {
    let is = Content::decode(content).map_err(usage)?.operation;
    if typed.iter().any(|t| *t != is) {
        return Err(usage(format!("this content belongs to {}. Nothing was approved", clean(&is))));
    }
    Ok(())
}
async fn content_of(id: &str) -> Result<Vec<u8>, Fault> {
    match ask(Request::Approval { id: id.into() }, SHORT).await? {
        Reply::Approval(b) => Ok(b),
        _ => Err(unexpected()),
    }
}

pub async fn approve(a: Approve) -> Out {
    if let Some(c) = &a.content {
        let mut signature = String::new();
        io::stdin().take(16 << 10).read_to_string(&mut signature).map_err(|e| usage(e.to_string()))?;
        let content = decode(c)?;
        belongs(&content, &a.operations)?;
        return Ok((done(ask(Request::Approve { content, signature }, SHORT).await?)?, 0));
    }
    let mut all = vec![];
    for id in &a.operations {
        let b = content_of(id).await?;
        // The core could answer with another operation than the one that was asked about.
        let c = Content::decode(&b).map_err(|e| Fault::new("Protocol", e))?;
        if c.operation != *id {
            return Err(Fault::new(
                "Protocol",
                format!("the core gave {} instead of {id}", clean(&c.operation)),
            ));
        }
        all.push((b, c));
    }
    if a.print {
        return Ok((all.iter().map(|x| BASE64.encode(&x.0) + "\n").collect(), 0));
    }
    all.iter().for_each(|x| eprint!("{}", show(&x.1)));
    confirm(&all.iter().map(|x| &x.1).collect::<Vec<_>>(), a.yes)?;
    let mut text = String::new();
    for (content, _) in all {
        let signature = sign_with(&content, a.key.as_deref())?;
        text += &done(ask(Request::Approve { content, signature }, SHORT).await?)?;
    }
    Ok((text, 0))
}
/// Works without a core, so that the key never has to be on its machine.
pub fn sign(s: &Sign) -> Out {
    let b = decode(&s.content)?;
    let c = Content::decode(&b).map_err(usage)?;
    eprint!("{}", show(&c));
    confirm(&[&c], s.yes)?;
    Ok((sign_with(&b, s.key.as_deref())?, 0))
}
fn decode(text: &str) -> Result<Vec<u8>, Fault> {
    BASE64.decode(text.trim()).map_err(|e| usage(format!("this is not what `--print` gave: {e}")))
}

pub fn show(c: &Content) -> String {
    let mut t = format!("{} of installation {}\n", clean(&c.operation), clean(&c.installation));
    if c.lost.is_empty() {
        t += "  it does not say what is lost, so count on everything\n";
    }
    for l in &c.lost {
        let place = if l.namespace.is_empty() { "an unknown namespace".into() } else { clean(&l.namespace) };
        t += &format!("  {}/{} in {place}  {}\n", clean(&l.kind), clean(&l.name), clean(&l.what));
        t += &format!("    ID {}\n", l.object);
    }
    t + &format!("  valid until {}, once\n", time(c.not_after))
}
fn confirm(all: &[&Content], yes: bool) -> Result<(), Fault> {
    if yes {
        return Ok(());
    }
    if !io::stdin().is_terminal() {
        return Err(usage("nobody is here to confirm").fix("use a terminal, or --yes"));
    }
    let what = match all {
        [c] if c.lost.len() == 1 => c.lost[0].name.clone(),
        _ => format!("{} losses", all.iter().map(|c| c.lost.len()).sum::<usize>()),
    };
    eprint!("Type `{}` to sign this: ", clean(&what));
    let mut l = String::new();
    io::stdin().read_line(&mut l).map_err(|e| usage(e.to_string()))?;
    if l.trim() == what { Ok(()) } else { Err(usage("not confirmed. Nothing was signed")) }
}
/// `ssh-keygen` knows security keys, agents and passphrases.
fn sign_with(content: &[u8], key: Option<&Path>) -> Result<String, Fault> {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default().join(".ssh");
    // The VM of `kermanich dev` has a key of its own.
    let own = || crate::remote::vm().and_then(|_| crate::dev::approver());
    let key = key.map(Path::to_owned).or_else(own).unwrap_or_else(|| home.join("id_ed25519_sk"));
    let at = |e: io::Error| Fault::new("CannotSign", format!("ssh-keygen: {e}"));
    if !key.exists() {
        return Err(usage(format!("there is no key {}", key.display())).fix("--key <file>"));
    }
    let mut p = Command::new("ssh-keygen")
        .args(["-Y", "sign", "-n", NAMESPACE, "-f"])
        .arg(&key)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(at)?;
    p.stdin.take().expect("it is piped").write_all(content).map_err(at)?;
    let o = p.wait_with_output().map_err(at)?;
    let text = String::from_utf8(o.stdout).unwrap_or_default();
    if !o.status.success() || text.is_empty() {
        return Err(Fault::new("CannotSign", "ssh-keygen made no signature. Nothing was approved"));
    }
    Ok(text)
}

pub async fn approver(c: ApproverCommand, json: bool) -> Out {
    let r = match c {
        ApproverCommand::List => {
            let Reply::Approvers(all) = ask(Request::Approvers, SHORT).await? else {
                return Err(unexpected());
            };
            if json {
                return Ok((format!("{:#}\n", serde_json::json!(all)), 0));
            }
            let one = |a: &Approver| {
                let kind = if a.hardware { "security key" } else { "software key" };
                let places = a.namespaces.join(", ");
                format!("{}  {kind}  {}\n  {}\n", clean(&a.name), clean(&places), clean(&a.key))
            };
            return Ok((all.iter().map(one).collect(), 0));
        }
        ApproverCommand::Add { name, key, namespaces, software } => {
            let text = std::fs::read_to_string(&key)
                .map_err(|e| usage(format!("cannot read {}: {e}", key.display())))?;
            if text.contains("PRIVATE") {
                return Err(usage("this is the private key").fix("give the file that ends in .pub"));
            }
            let mut namespaces: Vec<String> = namespaces.iter().map(|n| crate::path(n)).collect();
            if namespaces.is_empty() {
                namespaces.push("/".into());
            }
            let a = Approver { name, key: text.trim().into(), namespaces, hardware: !software };
            ask(Request::AddApprover(a), SHORT).await?
        }
        ApproverCommand::Remove { name } => ask(Request::RemoveApprover { name }, SHORT).await?,
    };
    Ok((done(r)?, 0))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn content_for_another_operation_is_not_sent() {
        let c = Content {
            installation: "i".into(),
            operation: "op-a".into(),
            plan_hash: "p".into(),
            lost: vec![],
            not_before: 1,
            not_after: 2,
        };
        assert!(belongs(&c.encode(), &["op-a".into()]).is_ok());
        for typed in [vec!["op-b".to_owned()], vec!["op-a".into(), "op-b".into()]] {
            let e = belongs(&c.encode(), &typed).unwrap_err();
            assert!(format!("{e:?}").contains("belongs to op-a"), "{e:?}");
        }
        assert!(belongs(b"x", &["op-a".into()]).is_err());
    }
}
