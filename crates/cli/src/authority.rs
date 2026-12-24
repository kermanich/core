//! `kermanich authority`: who signs the certificates of pages that no public authority has signed.
use crate::{
    Out,
    cluster::cluster,
    show::{age, clean, table},
    unexpected, usage,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use clap::Subcommand;
use kermanich_proto::{
    Fault,
    cluster::{AuthorityView, ClusterReply, ClusterRequest},
};
use sha2::{Digest, Sha256};

#[derive(Subcommand)]
pub enum AuthorityCommand {
    /// All of them. The same as without a word.
    List,
    /// Print the root that people install in their browsers and systems. It is no secret.
    Root {
        /// Not the one that signs, but this one.
        number: Option<u64>,
    },
    /// Make the next one. It signs nothing until `use`, so that people can install it first.
    New {
        /// It counts only for this name and those below it, such as example.com. More than one is possible.
        #[arg(long, value_name = "NAME")]
        only: Vec<String>,
    },
    /// Sign with this one from now on. Every page gets a new certificate, which can take up to a quarter of an hour.
    Use {
        /// Its number, as `kermanich authority` shows it.
        number: u64,
    },
}
pub async fn run(c: Option<AuthorityCommand>, json: bool) -> Out {
    let (mut root, mut new) = (None, false);
    let q = match c {
        None | Some(AuthorityCommand::List) => ClusterRequest::Authorities,
        Some(AuthorityCommand::Root { number }) => {
            root = Some(number);
            ClusterRequest::Authorities
        }
        Some(AuthorityCommand::New { only }) => {
            new = true;
            ClusterRequest::NewAuthority { only }
        }
        Some(AuthorityCommand::Use { number }) => ClusterRequest::UseAuthority { number },
    };
    let ClusterReply::Authorities(all) = cluster(q).await? else { return Err(unexpected()) };
    if let Some(number) = root {
        // Without a number the one that signs, or the one that will.
        let signs = all.iter().find(|a| a.signs).or(all.first());
        let one = number.map_or(signs, |n| all.iter().find(|a| a.number == n));
        let one = one.ok_or_else(|| match number {
            Some(n) => {
                Fault::new("NotFound", format!("there is no authority {n}")).fix("kermanich authority")
            }
            None => none(),
        })?;
        // It goes into a file, so nothing but the certificate.
        if fingerprint(&one.root).is_none() {
            return Err(unexpected());
        }
        return Ok((clean_pem(&one.root), 0));
    }
    if json {
        return Ok((format!("{:#}\n", serde_json::to_value(&all).map_err(|e| usage(e.to_string()))?), 0));
    }
    let mut out = show(&all);
    if let Some(a) = all.last().filter(|a| new && !a.signs && all.iter().any(|a| a.signs)) {
        out += &format!(
            "\nIt signs nothing yet. Let people install it, then: kermanich authority use {}\n",
            a.number
        );
    }
    Ok((out, 0))
}
/// After an upgrade from a release where every machine had a root of its own.
pub fn waits(first: u64) -> String {
    format!(
        "None of them signs yet, so pages are as they were: each machine signs with a root of its own.\n\
         One root for all machines comes in two steps. Until the second one nothing changes for anybody.\n\
         \x20 1. kermanich authority root {first} > root.pem   and install it wherever a root of a machine is now\n\
         \x20 2. kermanich authority use {first}\n"
    )
}
fn none() -> Fault {
    Fault::new("NoAuthority", "there is none yet. The first one comes with the first page, and after an upgrade only when it is finished")
        .fix("kermanich authority new")
}
fn show(all: &[AuthorityView]) -> String {
    if all.is_empty() {
        return "There is none yet. It is made with the first route, or now: kermanich authority new\n"
            .into();
    }
    let mut rows =
        vec![["NUMBER", "AGE", "STATE", "COUNTS FOR", "SHA-256 OF THE ROOT"].map(str::to_owned).to_vec()];
    for a in all {
        let only = if a.only.is_empty() { "all names".into() } else { clean(&a.only.join(", ")) };
        let state = if a.signs { "signs" } else { "does not sign" };
        let print = fingerprint(&a.root).unwrap_or_else(|| "unreadable".into());
        rows.push(vec![a.number.to_string(), age(a.made), state.into(), only, print]);
    }
    if !all.iter().any(|a| a.signs) {
        return table(&rows) + "\n" + &waits(all[0].number);
    }
    table(&rows)
        + "\nBrowsers trust the pages it signs after a person has installed its root:\n  kermanich authority root > root.pem\n"
}
fn body(pem: &str) -> Option<Vec<u8>> {
    let text: String = pem.lines().map(str::trim).filter(|l| !l.starts_with('-')).collect();
    STANDARD.decode(text).ok().filter(|b| !b.is_empty())
}
/// As browsers and `openssl x509 -fingerprint -sha256` show it.
fn fingerprint(pem: &str) -> Option<String> {
    let all: Vec<String> = Sha256::digest(body(pem)?).iter().map(|b| format!("{b:02X}")).collect();
    Some(all.join(":"))
}
fn clean_pem(pem: &str) -> String {
    pem.lines().map(clean).map(|l| l + "\n").collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn what_a_person_reads_about_authorities() {
        assert!(show(&[]).contains("kermanich authority new"));
        let root = "-----BEGIN CERTIFICATE-----\naGVsbG8=\n-----END CERTIFICATE-----\n".to_owned();
        let one = AuthorityView { number: 1, root: root.clone(), only: vec![], made: 0, signs: true };
        let two = AuthorityView { number: 2, only: vec!["example.com".into()], signs: false, ..one.clone() };
        let t = show(&[one.clone(), two]);
        // `printf hello | sha256sum`
        assert!(t.contains("2C:F2:4D:BA:5F:B0:A3:0E"), "{t}");
        assert!(t.contains("does not sign") && t.contains("example.com") && t.contains("all names"), "{t}");
        assert_eq!(clean_pem(&root), root);
        let late = AuthorityView { signs: false, ..one.clone() };
        assert!(show(&[late]).contains("kermanich authority use 1"));
        assert_eq!(fingerprint("nothing"), None);
    }
}
