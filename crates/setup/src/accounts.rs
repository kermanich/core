//! `accounts.yaml`: which accounts of AWS the broker may use, and how it proves who it is. `kermanich cloud connect`
//! writes it on every member. There is no secret in it.
use crate::{AWS, ETC, LIB, alone, fault, files::*, units::ACCOUNTS};
use kermanich_model::Value;
use kermanich_proto::Fault;
use std::{collections::BTreeMap, fs, path::Path, process::Command};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Proof {
    /// The role of the machine in AWS.
    Machine,
    /// IAM Roles Anywhere in this region, with a trust anchor and a profile of this alias.
    Certificate { region: String, alias: String },
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Connection {
    pub account: String,
    pub reader: String,
    pub writer: String,
    pub proof: Proof,
}
/// These words go into a file, into names of hosts and through a shell on other machines.
fn plain(s: &str) -> bool {
    !s.is_empty() && s.len() <= 64 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}
impl Connection {
    /// As the arguments of `kermanich machine connect`.
    pub fn words(&self) -> Vec<String> {
        let mut w = vec![self.account.clone(), self.reader.clone(), self.writer.clone()];
        if let Proof::Certificate { region, alias } = &self.proof {
            w.extend([region.clone(), alias.clone()]);
        }
        w
    }
    pub fn from_words(w: &[String]) -> Result<Connection, Fault> {
        let (account, reader, writer, proof) = match w {
            [a, r, w] => (a, r, w, Proof::Machine),
            [a, r, w, region, alias] => {
                (a, r, w, Proof::Certificate { region: region.clone(), alias: alias.clone() })
            }
            _ => return Err(fault("three words are needed, or five")),
        };
        if let Some(bad) = w.iter().find(|w| !plain(w)) {
            return Err(fault(format!("`{bad}` cannot be used here")));
        }
        is_account(account)?;
        Ok(Connection { account: account.clone(), reader: reader.clone(), writer: writer.clone(), proof })
    }
}
pub fn is_account(id: &str) -> Result<(), Fault> {
    let good = id.len() == 12 && id.bytes().all(|b| b.is_ascii_digit());
    good.then_some(()).ok_or_else(|| fault(format!("`{id}` is no account of AWS: it has 12 digits")))
}

type All = BTreeMap<String, Value>;
/// What cannot be read is an error and never "there is none": the other accounts in it would be lost.
fn read(text: &[u8]) -> Result<All, Fault> {
    let docs = kermanich_file::parse(ACCOUNTS, text).map_err(|e| fault(e.to_string()))?;
    let all = docs.first().and_then(|d| d.value.get("aws")).and_then(Value::as_map);
    let all =
        all.ok_or_else(|| fault(format!("{ACCOUNTS} has no `aws`")).fix("correct it, or move it away"))?;
    Ok(all.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
}
fn shown(all: All) -> String {
    let head = "# Accounts of AWS that this installation may use. `kermanich cloud connect aws` writes it on every member.\n";
    head.to_owned() + &kermanich_file::write(&Value::map([("aws", Value::map(all))]), None)
}
fn with(old: Option<&[u8]>, c: &Connection) -> Result<String, Fault> {
    let mut all = old.map_or_else(|| Ok(All::new()), read)?;
    let mut one = vec![("reader", Value::text(&c.reader)), ("writer", Value::text(&c.writer))];
    one.push(match &c.proof {
        Proof::Machine => ("machine", Value::Bool(true)),
        Proof::Certificate { region, alias } => {
            ("certificate", Value::map([("region", Value::text(region)), ("alias", Value::text(alias))]))
        }
    });
    all.insert(c.account.clone(), Value::map(one));
    Ok(shown(all))
}
/// `None`: no account is left.
fn without(old: &[u8], account: &str) -> Result<Option<String>, Fault> {
    let mut all = read(old)?;
    all.remove(account);
    Ok((!all.is_empty()).then(|| shown(all)))
}

fn services(what: &str) -> Result<(), Fault> {
    command(Command::new("systemctl").arg(what).args([AWS[0], AWS[1]]))
}
/// Writes the account and lets both programs read it. As root, on a member.
pub fn connect(c: &Connection) -> Result<(), Fault> {
    let _one = alone()?;
    if !Path::new(LIB).join(AWS[0]).is_file() {
        return Err(fault("these programs have no part for AWS").fix("kermanich upgrade, with a release"));
    }
    let new = with(read_if_there(Path::new(ACCOUNTS))?.as_deref(), c)?;
    write(Path::new(ACCOUNTS), new.as_bytes(), "root", "kermanich-broker", 0o640)?;
    // Also when nothing changed: a try before may have ended between the two.
    services("restart")
}
pub fn disconnect(account: &str) -> Result<(), Fault> {
    let _one = alone()?;
    let Some(old) = read_if_there(Path::new(ACCOUNTS))? else { return services("stop") };
    match without(&old, account)? {
        Some(left) => {
            write(Path::new(ACCOUNTS), left.as_bytes(), "root", "kermanich-broker", 0o640)?;
            services("restart")
        }
        None => {
            fs::remove_file(ACCOUNTS).map_err(|e| fault(format!("{ACCOUNTS}: {e}")))?;
            services("stop")
        }
    }
}
/// Accounts that this machine knows.
pub fn known() -> Result<Vec<String>, Fault> {
    let old = read_if_there(&Path::new(ETC).join("accounts.yaml"))?;
    Ok(old.map_or_else(|| Ok(All::new()), |t| read(&t))?.into_keys().collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn one(account: &str, proof: Proof) -> Connection {
        Connection { account: account.into(), reader: "r".into(), writer: "w".into(), proof }
    }
    #[test]
    fn other_accounts_stay_as_they_are() {
        let hand =
            "# by hand\naws:\n  \"111122223333\": {reader: a, writer: b, key: /etc/kermanich/aws/key}\n";
        let c = Proof::Certificate { region: "eu-central-1".into(), alias: "kermanich-prod".into() };
        let two = with(Some(hand.as_bytes()), &one("123456789012", c)).unwrap();
        let all = read(two.as_bytes()).unwrap();
        assert_eq!(all["111122223333"], read(hand.as_bytes()).unwrap()["111122223333"]);
        let c = &all["123456789012"];
        assert_eq!(c.get("certificate").unwrap().get("alias"), Some(&Value::text("kermanich-prod")));
        // Another proof replaces the one before.
        let two = with(Some(two.as_bytes()), &one("123456789012", Proof::Machine)).unwrap();
        let all = read(two.as_bytes()).unwrap();
        assert!(all["123456789012"].get("certificate").is_none() && all.len() == 2);
        let left = without(two.as_bytes(), "123456789012").unwrap().unwrap();
        assert_eq!(read(left.as_bytes()).unwrap(), read(hand.as_bytes()).unwrap());
        assert_eq!(without(left.as_bytes(), "111122223333").unwrap(), None);
    }
    #[test]
    fn a_file_that_cannot_be_read_is_not_replaced() {
        for bad in ["", "aws", "aws: []", "aws: {", "accounts: {}"] {
            assert!(with(Some(bad.as_bytes()), &one("123456789012", Proof::Machine)).is_err(), "{bad}");
            assert!(without(bad.as_bytes(), "123456789012").is_err(), "{bad}");
        }
    }
    #[test]
    fn words_come_back() {
        let c = Proof::Certificate { region: "eu-central-1".into(), alias: "kermanich-prod".into() };
        for c in [one("123456789012", c), one("123456789012", Proof::Machine)] {
            assert_eq!(Connection::from_words(&c.words()).unwrap(), c);
        }
        for bad in [&["12", "r", "w"][..], &["123456789012", "r;x", "w"], &["123456789012", "", "w"], &["a"]]
        {
            let words: Vec<String> = bad.iter().map(|w| (*w).to_owned()).collect();
            assert!(Connection::from_words(&words).is_err(), "{bad:?}");
        }
    }
}
