//! A machine that only runs programs: the agent, and this program for later. `spec4.md`, section 21.
use crate::{bundle::Manifest, *};
use kermanich_proto::{
    join::{Accepted, JoinToken},
    proof::GroupToken,
};

pub(crate) const PROGRAMS: [&str; 3] = ["kermanich", "kermanich-node", "kermanich-hold"];
/// A member reads repositories and calls other machines. This one does not.
const NOT_NEEDED: [&str; 2] = ["git", "openssh-client"];
/// The keys of the agent, its name, and what it holds.
const AGENT: &str = "/var/lib/kermanich-node";
const JOINED: &str = "/var/lib/kermanich-node/joined";
/// The agent reads it for as long as it has not joined.
const GROUP: &str = "/var/lib/kermanich-node/group";

/// What this machine has been given to join with.
#[derive(Clone, Debug)]
pub enum Joins {
    /// From `kermanich node add`: a person types its code.
    AsOne(JoinToken),
    /// From the launch template of a `NodeGroup`: its cloud says who it is.
    AsGroup(GroupToken),
}
impl Joins {
    pub fn read(text: &str) -> Option<Joins> {
        JoinToken::read(text).map(Joins::AsOne).or_else(|| GroupToken::read(text).map(Joins::AsGroup))
    }
    pub fn names_nobody(&self) -> bool {
        match self {
            Joins::AsOne(t) => t.cores.is_empty(),
            Joins::AsGroup(t) => t.cores.is_empty(),
        }
    }
    fn is_not(&self, j: &Accepted) -> bool {
        match self {
            Joins::AsOne(t) => t.name != j.name,
            Joins::AsGroup(t) => t.installation != j.installation,
        }
    }
}

/// Who this machine is, if it has joined. The agent has written it down.
pub(crate) fn joined() -> Result<Option<Accepted>, Fault> {
    let Some(b) = read_if_there(Path::new(JOINED))? else { return Ok(None) };
    serde_json::from_slice(&b).map(Some).map_err(|e| fault(format!("{JOINED}: {e}")))
}

impl Setup<'_> {
    /// It gets the agent and nothing of a member.
    pub(crate) fn only_runs_programs(&self) -> bool {
        self.o.join.is_some() || self.o.image
    }
    pub(crate) fn wanted(&self) -> &'static [&'static str] {
        if self.only_runs_programs() { &PROGRAMS } else { &crate::PROGRAMS }
    }
    pub(crate) fn packages_wanted(&self) -> Vec<&'static str> {
        let all = PACKAGES.into_iter();
        all.filter(|p| !self.only_runs_programs() || !NOT_NEEDED.contains(p)).collect()
    }
    /// Can be cut off anywhere and run again, also with a token that is used up.
    pub(crate) async fn plain(&mut self, t: &Joins) -> Done {
        self.machine()?;
        let _lock = alone()?;
        if Path::new(ETC).join("installation.yaml").exists() {
            return Err(fault("this machine is a member of an installation, and a node of it already")
                .fix("to take the store off it: sudo kermanich member leave"));
        }
        let is = joined()?;
        if let Some(j) = is.as_ref().filter(|j| t.is_not(j)) {
            return Err(fault(format!("this machine is already node `{}` of `{}`", j.name, j.installation)));
        }
        let programs = self.programs_to_copy()?;
        self.packages()?;
        for (path, mode) in [(LIB, 0o755), (ETC, 0o755), (AGENT, 0o700)] {
            make_folder(Path::new(path), "root", "root", mode)?;
        }
        let left = read_if_there(Path::new(PENDING))?.unwrap_or_default();
        if String::from_utf8_lossy(&left).lines().any(|l| l == "kermanich-node") {
            self.restart.push("kermanich-node");
        }
        // A try to become a member that did not get in has left the programs of one. `upgrade` would take this
        // machine for a member.
        upgrade::only_agent()?;
        self.agent_programs(programs)?;
        self.without_programs()?;
        self.agent_units()?;
        if let (None, Joins::AsGroup(t)) = (&is, t) {
            // The agent asks by itself, also after a restart, so nothing here has to wait.
            let token = t.write().map_err(|e| fault(e.to_string()))?;
            write(Path::new(GROUP), token.as_bytes(), "root", "root", 0o600)?;
        }
        if let (None, Joins::AsOne(t)) = (&is, t) {
            (self.say)("Joining the others".into());
            let token = t.write().map_err(|e| fault(e.to_string()))?;
            let mut c = Command::new(Path::new(LIB).join("kermanich-node"));
            match c.args(["join", &token]).status() {
                Ok(s) if s.success() => {}
                Ok(_) => {
                    return Err(fault("the machine was not taken in").fix(format!(
                        "the reason is above. With a new token of `kermanich node add {}`, run setup again",
                        t.name
                    )));
                }
                Err(e) => return Err(fault(format!("kermanich-node: {e}"))),
            }
        }
        command(Command::new("systemctl").args(["enable", "--now", "--quiet", units::copies().0]))?;
        self.enable("kermanich-node")?;
        tokio::time::sleep(Duration::from_secs(3)).await;
        if !is_active("kermanich-node") {
            return Err(fault("kermanich-node does not stay up").fix("journalctl -u kermanich-node -n 50"));
        }
        (self.say)(match joined()? {
            Some(j) => format!("Ready. {} runs programs of the others from now on", j.name),
            None => "The agent asks to join its group. What it hears: journalctl -u kermanich-node".into(),
        });
        Ok(())
    }
    /// What an image needs, so that `setup --join` finds everything on each machine that is made from it. Two machines
    /// with the same key or name would be one to the others, so nothing that makes them runs here.
    pub(crate) fn image(&mut self) -> Done {
        self.machine()?;
        let _lock = alone()?;
        let of_agent = match fs::read_dir(AGENT) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
            Err(e) => return Err(fault(format!("{AGENT}: {e}"))),
            Ok(mut d) => d.next().is_some(),
        };
        if of_agent || Path::new(ETC).join("installation.yaml").exists() {
            return Err(fault(
                "this machine belongs to an installation, or did. Its keys would be in every copy",
            )
            .fix("make the image on a new Debian 13"));
        }
        let programs = self.programs_to_copy()?;
        self.packages()?;
        make_folder(Path::new(LIB), "root", "root", 0o755)?;
        make_folder(Path::new(ETC), "root", "root", 0o755)?;
        self.agent_programs(programs)?;
        self.agent_units()?;
        (self.say)("Ready to be an image. Nothing runs here, and it has no name and no keys".into());
        Ok(())
    }
    fn agent_programs(&mut self, copy: Option<Copy>) -> Done {
        if let Some(Copy { manifest, programs }) = copy {
            let programs: Vec<_> =
                programs.into_iter().filter(|(n, _)| PROGRAMS.contains(&n.as_str()) || n == IMAGES).collect();
            for (name, b) in programs {
                // Copies keep the program that holds them. New ones take the new one.
                let agent = name == "kermanich-node";
                if self.put(Path::new(LIB), vec![(name, b)])? && agent {
                    self.restarts("kermanich-node")?;
                }
            }
            self.vouched(&manifest)?;
        }
        if let Some(from) = self.o.from.clone() {
            upgrade::others(&from)?;
        }
        self.links()
    }
    fn vouched(&self, m: &Manifest) -> Done {
        upgrade::installs(m, &[upgrade::Part::Agent])?;
        upgrade::write_origin(&self.o.origin)
    }
    /// The units of the agent, as setup writes them for a member too.
    pub(crate) fn agent_units(&mut self) -> Done {
        let folder = Path::new(UNITS);
        for u in units::all_of(false).into_iter().filter(|u| u.name == "kermanich-node") {
            let file = format!("{}.service", u.name);
            if self.replace(Some(u.name), &folder.join(&file), u.text.as_bytes(), "root", 0o644)? {
                self.changed(file);
            }
        }
        for (file, text) in units::for_agent() {
            write(&folder.join(file), text.as_bytes(), "root", "root", 0o644)?;
        }
        command(Command::new("systemctl").arg("daemon-reload"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kermanich_proto::{node::CoreAt, tls::PublicKey};

    #[test]
    fn both_kinds_of_token_are_told_apart() {
        let core = CoreAt { address: "192.0.2.1:14610".parse().unwrap(), key: PublicKey([1; 32]) };
        let mut group = GroupToken {
            cores: vec![core],
            installation: "test".into(),
            group: "g".into(),
            cloud: "aws".into(),
            region: "eu-north-1".into(),
        };
        let text = group.write().unwrap();
        let t = Joins::read(&format!(" {text}\n")).unwrap();
        assert!(matches!(&t, Joins::AsGroup(g) if *g == group) && !t.names_nobody());
        assert!(Joins::read(&text[..text.len() - 9]).is_none(), "a part is missing");
        assert!(Joins::read(text.trim_start_matches("kg1.")).is_none());
        group.cores.clear();
        assert!(Joins::read(&group.write().unwrap()).unwrap().names_nobody());
        // Run again on a machine that has joined: fine for the same installation, whatever its name is by now.
        let j = |installation: &str| Accepted {
            node: kermanich_model::Id::from_parts(1, 1),
            name: "web-1".into(),
            installation: installation.into(),
            cores: vec![],
            address: "100.64.3.1".parse().unwrap(),
            packet_size: 0,
            mode: String::new(),
        };
        assert!(!t.is_not(&j("test")) && t.is_not(&j("other")));
    }
}
