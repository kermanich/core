//! Machines that want to be members of the store, before they are. See `spec4.md`, section 21.
//!
//! Compared with kubeadm (kubernetes 082d04543b44, cmd/kubeadm/app/phases/copycerts/copycerts.go): there the
//! encrypted keys lie in the store for two hours, and what opens them is part of the command that a person copies.
//! Here the token opens nothing. A person carries a code back, and the keys are encrypted for one machine after
//! that. They are never in the store, and so not here either.
use crate::{
    db::{Tx, View},
    nodes::{TOKEN_MS, TokenRow, machines},
};
use kermanich_model::Value;
use kermanich_proto::{
    Fault,
    cluster::{AskMember, AskingView, JoinMember, Newcomer, same_code, token_hash},
    tls::PublicKey,
};

/// How long the leader keeps what it is to pass on.
pub const GIVEN_MS: u64 = TOKEN_MS;

/// How far a machine is that asks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Waits,
    Accepted,
    Done,
}
const TWICE: &str = "two machines have used this token. Make a new one, and find out who the other was";

fn no(why: &str) -> Fault {
    Fault::new("BadToken", why)
}
fn old() -> Fault {
    no("this token is too old. Make a new one with `kermanich member add`")
}
fn find(v: &View, secret: &str, name: &str) -> Result<TokenRow, Fault> {
    let t = v.row::<TokenRow>(&token_hash(secret)).filter(|t| t.member && t.name == name);
    let t = t.ok_or_else(|| no("this token is not known here, or belongs to another name"))?;
    match &t.refused {
        Some(why) => Err(no(why)),
        None => Ok(t),
    }
}
/// Another machine than the first one. Once a person has said which is the right one, only the other is refused.
fn second(tx: &mut Tx, t: TokenRow, key: &PublicKey, settled: bool) -> Fault {
    if !t.rival {
        let detail = [("name", t.name.as_str().into()), ("key", key.fingerprint().into())];
        tx.audit(None, "a token was used twice", Value::map(detail));
    }
    if settled {
        if !t.rival {
            tx.put(TokenRow { rival: true, ..t });
        }
        return no("another machine has used this token");
    }
    tx.put(TokenRow { refused: Some(TWICE.into()), ..t });
    no(TWICE)
}
fn note(tx: &mut Tx, what: &str, is: &Newcomer) {
    let detail = [
        ("name", is.name.as_str().into()),
        ("key", is.key.fingerprint().into()),
        ("address", is.address.as_str().into()),
    ];
    tx.audit(None, what, Value::map(detail));
}

/// One question of a machine without keys. Asking again gives the same answer, and changes nothing.
///
/// What is refused may have to be written all the same, so the caller commits in any case.
pub fn ask(v: &View, tx: &mut Tx, q: &AskMember) -> Result<Stage, Fault> {
    let t = find(v, &q.secret, &q.is.name)?;
    let (settled, is) = (t.accepted.is_some(), t.is.clone());
    match (&t.used, is) {
        (None, _) if t.until <= tx.now => Err(old()),
        (None, _) => {
            // A machine that runs programs already becomes a member as the same one, or not at all.
            let known = machines(v).into_iter().find(|m| m.name == q.is.name).and_then(|m| m.key);
            if known.is_some_and(|k| q.is.node != Some(k)) {
                return Err(no("another machine has this name already, with another key"));
            }
            if q.is.address.parse::<std::net::SocketAddr>().is_err() {
                return Err(Fault::new("BadAddress", "the address has to be like 192.0.2.12:14611"));
            }
            note(tx, "a machine asks to be a member", &q.is);
            tx.put(TokenRow { used: Some(q.is.key), is: Some(Box::new(q.is.clone())), ..t });
            Ok(Stage::Waits)
        }
        // The program may be another one after a restart. The code does not cover it.
        (Some(_), Some(is)) if *is == (Newcomer { program: is.program.clone(), ..q.is.clone() }) => {
            if t.done && !q.done {
                return Err(no("this machine has said that it has the keys. Make a new token"));
            }
            if !settled {
                return if t.until <= tx.now { Err(old()) } else { Ok(Stage::Waits) };
            }
            if q.done && !t.done {
                note(tx, "the keys of the installation arrived", &q.is);
                tx.put(TokenRow { done: true, ..t });
                return Ok(Stage::Done);
            }
            match t.done {
                true => Ok(Stage::Done),
                false if t.until <= tx.now => Err(old()),
                false => Ok(Stage::Accepted),
            }
        }
        _ => Err(second(tx, t, &q.is.key, settled)),
    }
}

/// Those that ask now, and those that were accepted a short time ago.
pub fn asking(v: &View, now: u64, installation: &str, given: &dyn Fn(&str) -> bool) -> Vec<AskingView> {
    let mut all: Vec<AskingView> = v
        .rows::<TokenRow>("")
        .into_iter()
        .filter(|t| t.member && t.refused.is_none() && t.until > now)
        .filter_map(|t| {
            Some(AskingView {
                is: *t.is?,
                installation: installation.into(),
                accepted: t.accepted.is_some(),
                given: given(&t.hash),
                done: t.done,
                token: t.hash,
            })
        })
        .collect();
    all.sort_by(|a, b| a.is.name.cmp(&b.is.name));
    all
}

/// A person has typed the code of this machine. Gives the hash of its token. `keys`: there are some for it.
pub fn accept(
    v: &View,
    tx: &mut Tx,
    who: &str,
    installation: &str,
    name: &str,
    code: &str,
    keys: bool,
) -> Result<String, Fault> {
    let its = |t: &TokenRow| t.member && t.name == name && t.refused.is_none() && t.until > tx.now;
    let t = v.rows::<TokenRow>("").into_iter().find(its);
    let Some((t, is)) = t.and_then(|t| Some((t.clone(), t.is?))) else {
        return Err(Fault::new("NotFound", format!("no machine asks to be the member {name}"))
            .fix(format!("run on the new machine what `kermanich member add {name}` has printed")));
    };
    if !same_code(code, &is.code(installation, &t.hash)) {
        return Err(Fault::new("WrongCode", "this is not the code of the machine that asks").fix(
            "read it from the screen of the new machine. If it is the same there, somebody else is asking",
        ));
    }
    if t.done {
        return Ok(t.hash);
    }
    if !keys && !is.receiving.is_empty() {
        return Err(Fault::new("NeedsKeys", format!("{name} has no keys yet, and only root can read them"))
            .fix(format!("sudo kermanich member accept {name} <code>, on a member")));
    }
    let hash = t.hash.clone();
    if t.accepted.is_none() {
        note(tx, "a member was accepted", &is);
        if keys {
            note(tx, "the keys of the installation were handed over", &is);
        }
        // From now on both tokens are good for this machine only, which still has to start its programs.
        let until = tx.now + TOKEN_MS;
        if let Some(node) = is.node {
            let its = |n: &TokenRow| !n.member && n.name == name && n.replace.is_none() && n.used.is_none();
            if let Some(n) = v.rows::<TokenRow>("").into_iter().find(its) {
                tx.put(TokenRow { expects: Some(node), until, ..n });
            }
        }
        tx.put(TokenRow { accepted: Some(who.into()), until, ..t });
    }
    Ok(hash)
}

/// Checks a machine that wants to be a member now. `proven`: it has shown that it has the keys of the
/// installation. `member`: it is one already.
///
/// What is refused may have to be written all the same, so the caller commits in any case.
pub fn join(
    v: &View,
    tx: &mut Tx,
    q: &JoinMember,
    installation: &str,
    proven: bool,
    member: bool,
) -> Result<(), Fault> {
    let t = find(v, &q.secret, &q.name)?;
    let over = t.until <= tx.now;
    match t.used {
        // Its answer may have been lost. Later only a member may ask again.
        Some(k) if k == q.key && member => Ok(()),
        Some(k) if k != q.key => {
            // Whoever has this token in a record of old times must not be able to do anything with it.
            let settled = t.accepted.is_some() || t.is.is_none() || over;
            Err(second(tx, t, &q.key, settled))
        }
        _ if over => Err(old()),
        Some(_) if proven || t.accepted.is_some() => Ok(()),
        None if proven => {
            tx.audit(None, "a member joins", Value::map([("name", q.name.as_str().into())]));
            tx.put(TokenRow { used: Some(q.key), ..t });
            Ok(())
        }
        // A release from before has the keys and does not know that it has to show it.
        _ => {
            let is = Newcomer {
                name: q.name.clone(),
                address: q.address.clone(),
                key: q.key,
                node: None,
                receiving: vec![],
                program: q.program.clone(),
            };
            let is = t.is.clone().map_or(is, |i| *i);
            let code = is.code(installation, &t.hash);
            if t.used.is_none() {
                note(tx, "a machine asks to be a member", &is);
                tx.put(TokenRow { used: Some(q.key), is: Some(Box::new(is)), ..t });
            }
            let text =
                "it did not show that it has the keys of the installation, so a person has to accept it";
            Err(Fault::new("NotAccepted", text)
                .fix(format!("kermanich member accept {} {code}, on another member", q.name)))
        }
    }
}
