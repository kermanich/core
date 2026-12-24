//! The machines, and how commands and files get there.
use super::order::{All, Seen};
use crate::{cluster::cluster, show::clean, unexpected, usage};
use kermanich_proto::{
    Fault,
    cluster::{ClusterReply, ClusterRequest},
};
use kermanich_setup::{sum, units::LIB};
use std::{collections::BTreeMap, path::Path, process::Stdio, sync::Arc, time::Duration};
use tokio::{process::Command, task::JoinSet};

/// Where the new program lies on every machine, to look at old ones.
pub const TOOL: &str = "tool/kermanich";
/// At the same time.
const ASKED: usize = 16;

pub struct Site {
    pub how: super::How,
    /// Name and host. `None`: this machine.
    pub hosts: BTreeMap<String, Option<String>>,
}
/// Names and paths go through a shell on the other side.
fn quoted(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}
/// Name and node ID of this machine.
fn own() -> Option<(String, String)> {
    let docs = kermanich_file::parse("", &std::fs::read("/etc/kermanich/installation.yaml").ok()?).ok()?;
    let get = |k| docs.first()?.value.get(k)?.as_text().map(str::to_owned);
    Some((get("node.name")?, get("node.id")?))
}
/// The name of this machine in the installation that answered, if it belongs to that one. A person may ask another
/// installation from here, and that one may have a machine with the same name.
fn here(own: (String, String), sockets: &Path, nodes: &[(&str, &str)]) -> Option<String> {
    if sockets == Path::new("/run/kermanich") {
        return Some(own.0);
    }
    nodes.iter().find(|(_, id)| *id == own.1).map(|(name, _)| (*name).to_owned())
}
/// A core that is alone and was never given an address calls itself `local`, and not by the name of its machine. `here`:
/// the name of this machine, if a core of this installation runs on it. Then it can only be that one.
fn placed(mut members: Vec<(String, Option<String>)>, here: Option<&str>) -> Vec<(String, Option<String>)> {
    if let ([(name, host)], Some(here)) = (&mut members[..], here)
        && host.as_ref().is_none_or(|h| h.is_empty())
    {
        *name = here.to_owned();
    }
    members
}
/// The same in what that core says about itself: everything else here goes by the names of the machines.
pub(super) fn by_machine(name: &str, mut s: Seen) -> Seen {
    if let Some(Ok(c)) = &mut s.core
        && let [m] = &mut c.members[..]
        && m.address.is_empty()
    {
        m.name = name.to_owned();
    }
    s
}
/// What a person says with `--at` and `--without`. One machine can be in both: the same words are used again when it is
/// away.
fn told(
    mut hosts: BTreeMap<String, Option<String>>,
    at: &[String],
    without: &[String],
) -> Result<BTreeMap<String, Option<String>>, Fault> {
    let unknown = |n: &str| usage(format!("there is no machine `{n}`"));
    for a in at {
        let (n, h) = a.split_once('=').ok_or_else(|| usage(format!("`{a}`: write NAME=HOST")))?;
        *hosts.get_mut(n).ok_or_else(|| unknown(n))? = Some(h.to_owned());
    }
    for n in without {
        hosts.remove(n).ok_or_else(|| unknown(n))?;
    }
    Ok(hosts)
}
impl Site {
    /// All machines that the cluster knows.
    pub async fn find(how: super::How) -> Result<Site, Fault> {
        let ClusterReply::Members(members) = cluster(ClusterRequest::Members).await? else {
            return Err(unexpected());
        };
        let ClusterReply::Nodes(nodes) = cluster(ClusterRequest::Nodes).await? else {
            return Err(unexpected());
        };
        let host = |a: &str| Some(a.rsplit_once(':').map_or(a, |x| x.0).to_owned());
        let ids: Vec<(&str, &str)> = nodes.iter().map(|n| (n.name.as_str(), n.id.as_str())).collect();
        let here = own().and_then(|o| here(o, &crate::sockets(), &ids));
        let nodes = nodes.iter().filter(|n| n.state != "joining").map(|n| (n.name.clone(), host(&n.address)));
        let mut hosts: BTreeMap<String, Option<String>> = nodes.collect();
        let core_here = Path::new("/var/lib/kermanich/log").exists();
        let members = members.iter().map(|m| (m.name.clone(), host(&m.address))).collect();
        hosts.extend(placed(members, here.as_deref().filter(|_| core_here)));
        if let Some(h) = here.and_then(|n| hosts.get_mut(&n)) {
            *h = None;
        }
        let hosts = told(hosts, &how.at, &how.without)?;
        // A host that begins with a dash would be an option of SSH.
        let bad = |h: &Option<String>| h.as_ref().is_some_and(|h| h.is_empty() || h.starts_with('-'));
        if let Some((n, _)) = hosts.iter().find(|(_, h)| bad(h)) {
            return Err(usage(format!("nobody knows where {n} is: --at {n}=<host>")));
        }
        Ok(Site { how, hosts })
    }
    fn command(&self, machine: &str, line: &str) -> Command {
        let sudo = format!("sudo -n sh -c {}", quoted(line));
        let mut c = match &self.hosts[machine] {
            None => {
                let root = rustix::process::geteuid().is_root();
                let mut c = Command::new("sh");
                c.args(["-c", if root { line } else { &sudo }]);
                c
            }
            Some(host) => {
                let mut words = self.how.ssh.split_whitespace();
                let mut c = Command::new(words.next().unwrap_or("ssh"));
                c.args(words);
                for o in
                    ["BatchMode=yes", "ConnectTimeout=10", "ServerAliveInterval=5", "ServerAliveCountMax=4"]
                {
                    c.args(["-o", o]);
                }
                c.arg(format!("{}@{host}", self.how.user)).arg("--");
                c.arg(if self.how.user == "root" { line } else { &sudo });
                c
            }
        };
        c.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
        c
    }
    pub async fn run(&self, machine: &str, line: &str, seconds: u64) -> Result<String, String> {
        self.ends(self.command(machine, line), seconds).await
    }
    async fn ends(&self, mut c: Command, seconds: u64) -> Result<String, String> {
        let o = tokio::time::timeout(Duration::from_secs(seconds), c.output()).await;
        let o = o.map_err(|_| format!("no end within {seconds} s"))?.map_err(|e| e.to_string())?;
        if o.status.success() {
            return Ok(String::from_utf8_lossy(&o.stdout).into_owned());
        }
        let e = String::from_utf8_lossy(&o.stderr);
        let lines: Vec<String> = e.trim().lines().map(clean).collect();
        // What went well before is of no use here.
        let lines = &lines[lines.iter().position(|l| l.starts_with("error:")).unwrap_or(0)..];
        match lines.is_empty() {
            true => Err(o.status.to_string()),
            false => Err(lines[lines.len().saturating_sub(6)..].join(" | ")),
        }
    }
    pub async fn tool(&self, machine: &str, args: &str, seconds: u64) -> Result<String, String> {
        self.run(machine, &format!("{LIB}/{TOOL} {args}"), seconds).await
    }
    /// Copies a file if it is not there already. The machine compares the content itself.
    pub async fn send(&self, machine: &str, file: &Path, to: &str) -> Result<(), String> {
        let at = |e: &dyn std::fmt::Display| format!("{}: {e}", file.display());
        let sum = sum(&std::fs::read(file).map_err(|e| at(&e))?);
        let full = format!("{LIB}/{to}");
        let check = |p: &str| format!("echo '{sum}  {p}' | sha256sum -c --status");
        if self.run(machine, &check(&full), 60).await.is_ok() {
            return Ok(());
        }
        let folder = full.rsplit_once('/').map_or(LIB, |x| x.0);
        let new = format!("{full}.new");
        let line = format!(
            "umask 022; mkdir -p {folder} && cat > {new} && chmod 755 {new} && {} && mv {new} {full}",
            check(&new)
        );
        let mut c = self.command(machine, &line);
        c.stdin(std::fs::File::open(file).map_err(|e| at(&e))?);
        self.ends(c, 900).await.map(|_| ()).map_err(|e| at(&e))
    }
    pub async fn look(self: &Arc<Self>) -> All {
        let (mut all, mut jobs) = (All::new(), JoinSet::new());
        for n in self.hosts.keys().cloned() {
            if jobs.len() >= ASKED
                && let Some(Ok((n, s))) = jobs.join_next().await
            {
                all.insert(n, s);
            }
            let me = self.clone();
            jobs.spawn(async move {
                let t = me.tool(&n, "machine look", 45).await;
                let s = t.and_then(|t| serde_json::from_str::<Seen>(&t).map_err(|e| format!("{e}: {t}")));
                let s = s.map(|s| by_machine(&n, s));
                (n, s)
            });
        }
        while let Some(r) = jobs.join_next().await {
            if let Ok((n, s)) = r {
                all.insert(n, s);
            }
        }
        // Whoever is missing here would count as well.
        for n in self.hosts.keys() {
            all.entry(n.clone()).or_insert_with(|| Err("the question ended".into()));
        }
        all
    }
}

#[cfg(test)]
mod tests {
    use super::{here, placed, told};
    use std::{collections::BTreeMap, path::Path};

    #[test]
    fn a_core_without_an_address_is_the_one_on_this_machine() {
        let m = |n: &str, h: &str| (n.to_owned(), Some(h.to_owned()));
        assert_eq!(placed(vec![m("local", "")], Some("shop")), [m("shop", "")]);
        // The core of another installation, so a person has to say where it is.
        assert_eq!(placed(vec![m("local", "")], None), [m("local", "")]);
        assert_eq!(placed(vec![m("a", "192.0.2.1")], Some("shop")), [m("a", "192.0.2.1")]);
        let two = || vec![m("a", "192.0.2.1"), m("b", "")];
        assert_eq!(placed(two(), Some("a")), two());
    }
    #[test]
    fn a_machine_of_the_same_name_elsewhere_is_not_this_one() {
        let own = || ("shop".to_owned(), "id-of-shop".to_owned());
        let (core, key) = (Path::new("/run/kermanich"), Path::new("/home/a/.config/kermanich/run-7"));
        assert_eq!(here(own(), core, &[]).as_deref(), Some("shop"));
        assert_eq!(here(own(), key, &[("shop", "another"), ("web", "more")]), None);
        // Its own installation, asked over a key.
        assert_eq!(here(own(), key, &[("shop", "id-of-shop")]).as_deref(), Some("shop"));
    }
    #[test]
    fn a_machine_that_is_left_out_may_have_an_address() {
        let hosts = || BTreeMap::from([("m1".to_owned(), None), ("m4".into(), Some("192.0.2.4".into()))]);
        let say = |at: &[&str], without: &[&str]| {
            let l = |x: &[&str]| x.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
            told(hosts(), &l(at), &l(without)).map_err(|f| f.text)
        };
        assert_eq!(say(&["m4=192.0.2.9"], &["m4"]).unwrap().into_keys().collect::<Vec<_>>(), ["m1"]);
        assert_eq!(say(&["m4=192.0.2.9"], &[]).unwrap()["m4"].as_deref(), Some("192.0.2.9"));
        for (at, without) in [(&["m5=192.0.2.9"][..], &[][..]), (&[], &["m5"])] {
            assert!(say(at, without).unwrap_err().contains("no machine `m5`"));
        }
    }
}
