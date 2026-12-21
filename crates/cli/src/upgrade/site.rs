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
fn own_name() -> Option<String> {
    let docs = kermanich_file::parse("", &std::fs::read("/etc/kermanich/installation.yaml").ok()?).ok()?;
    docs.first()?.value.get("node.name")?.as_text().map(str::to_owned)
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
        let nodes = nodes.iter().filter(|n| n.state != "joining").map(|n| (n.name.clone(), host(&n.address)));
        let mut hosts: BTreeMap<String, Option<String>> = nodes.collect();
        hosts.extend(members.iter().map(|m| (m.name.clone(), host(&m.address))));
        let unknown = |n: &str| usage(format!("there is no machine `{n}`"));
        for n in &how.without {
            hosts.remove(n).ok_or_else(|| unknown(n))?;
        }
        if let Some(h) = own_name().and_then(|n| hosts.get_mut(&n)) {
            *h = None;
        }
        for a in &how.at {
            let (n, h) = a.split_once('=').ok_or_else(|| usage(format!("`{a}`: write NAME=HOST")))?;
            *hosts.get_mut(n).ok_or_else(|| unknown(n))? = Some(h.to_owned());
        }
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
