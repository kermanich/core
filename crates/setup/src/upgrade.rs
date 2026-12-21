//! What `kermanich upgrade` does on one machine: look, replace one part, or take it back. Every step can be
//! cut off anywhere and repeated.
use crate::{bundle::*, files::*, units::LIB, *};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// What is replaced together on a machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Part {
    /// OpenBao, which never goes back: it may have changed its files.
    Secrets,
    /// The core and everything around it.
    Services,
    /// The node agent.
    Agent,
}
impl Part {
    pub fn name(self) -> &'static str {
        match self {
            Part::Secrets => "secrets",
            Part::Services => "services",
            Part::Agent => "agent",
        }
    }
    pub fn parse(s: &str) -> Option<Part> {
        [Part::Secrets, Part::Services, Part::Agent].into_iter().find(|p| p.name() == s)
    }
    pub fn programs(self) -> &'static [&'static str] {
        match self {
            Part::Secrets => &[],
            Part::Services => &[
                "kermanich",
                "kermanich-core",
                "kermanich-courier",
                "kermanich-engine-postgres",
                "kermanich-ui",
            ],
            Part::Agent => &["kermanich-node", "kermanich-hold"],
        }
    }
    fn units(self) -> Vec<&'static str> {
        let mine = |u: &units::Unit| match self {
            Part::Secrets => u.name == "openbao",
            p => p.programs().contains(&u.program),
        };
        units::all().iter().filter(|u| mine(u)).map(|u| u.name).collect()
    }
    fn installed(self) -> PathBuf {
        Path::new(LIB).join(format!("{}.json", self.name()))
    }
    /// The programs from before.
    fn before(self) -> PathBuf {
        Path::new(LIB).join("before").join(self.name())
    }
}

/// How one part of a machine is.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Installed {
    pub program: Program,
    /// Of its bundle.
    pub id: String,
    /// What `back` would bring.
    pub before: Option<Program>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UnitState {
    pub name: String,
    pub active: bool,
    /// How often systemd had to start it again.
    pub restarts: u32,
    /// It runs a program that is no longer the installed one.
    pub stale: bool,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Machine {
    pub name: String,
    pub cpu: String,
    /// It has a core, and not only a node agent.
    pub member: bool,
    pub services: Option<Installed>,
    pub agent: Option<Installed>,
    pub units: Vec<UnitState>,
    /// Whether its OpenBao is the one that this release wants, and `Active`, `Standby` or what is wrong.
    pub openbao: Option<(bool, String)>,
    /// `None`: well.
    pub courier: Option<String>,
    pub free_mib: u64,
    /// Processes that hold copies, with the moment of their start.
    pub holders: BTreeMap<u32, u64>,
}

fn agent_folder() -> &'static Path {
    let lib = Path::new(LIB);
    // A machine that only is a node has its two programs here.
    if lib.join("kermanich-node").exists() { lib } else { Path::new("/usr/local/bin") }
}
fn folder_of(p: Part) -> &'static Path {
    if p == Part::Agent { agent_folder() } else { Path::new(LIB) }
}
/// The part as it was last installed completely. From the first release there is no file about it.
fn installed(p: Part) -> Result<Option<Manifest>, Fault> {
    match Manifest::read_file(&p.installed())? {
        Some(m) => Ok(Some(m)),
        None if folder_of(p).join(p.programs()[0]).exists() => {
            Manifest::of(folder_of(p), Program::default(), p.programs()).map(Some)
        }
        None => Ok(None),
    }
}
/// Of what is installed here, if anything.
pub(crate) fn release() -> Result<Option<u32>, Fault> {
    Ok(installed(Part::Services)?.map(|m| m.program.release))
}
/// Setup has put all programs of this bundle into place.
pub(crate) fn installs(m: &Manifest) -> Done {
    for p in [Part::Services, Part::Agent] {
        write(&p.installed(), m.text().as_bytes(), "root", "root", 0o644)?;
    }
    Ok(())
}
fn shown(unit: &str, what: &str) -> String {
    let o = Command::new("systemctl").args(["show", "--value", "-p", what, unit]).output();
    o.map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned()).unwrap_or_default()
}
/// The kernel says so when the file of a running program was replaced.
pub(crate) fn stale(unit: &str) -> bool {
    fs::read_link(format!("/proc/{}/exe", shown(unit, "MainPID")))
        .is_ok_and(|p| p.to_string_lossy().ends_with(" (deleted)"))
}
fn holders() -> BTreeMap<u32, u64> {
    let mut all = BTreeMap::new();
    for e in fs::read_dir("/proc").into_iter().flatten().flatten() {
        let Some(pid) = e.file_name().to_str().and_then(|n| n.parse().ok()) else { continue };
        let stat = fs::read_to_string(e.path().join("stat")).unwrap_or_default();
        // "12 (name with spaces) S …", where the start is the 22nd word of all.
        let Some((name, rest)) = stat.rsplit_once(')') else { continue };
        // The kernel keeps 15 characters.
        if name.ends_with("(kermanich-hold")
            && let Some(at) = rest.split_whitespace().nth(19).and_then(|w| w.parse().ok())
        {
            all.insert(pid, at);
        }
    }
    all
}

pub async fn look() -> Result<Machine, Fault> {
    let member = Path::new(LIB).join("kermanich-core").exists();
    let part = |p: Part| -> Result<Option<Installed>, Fault> {
        let Some(m) = installed(p)? else { return Ok(None) };
        let before = Manifest::read(&p.before())?.filter(|b| b.id() != m.id()).map(|b| b.program);
        Ok(Some(Installed { id: m.id(), program: m.program, before }))
    };
    let names = units::all().into_iter().map(|u| u.name).filter(|u| member || *u == "kermanich-node");
    let units = names.map(|u| UnitState {
        name: u.into(),
        active: is_active(u),
        restarts: shown(u, "NRestarts").parse().unwrap_or_default(),
        stale: stale(u),
    });
    let units = units.collect();
    let (mut openbao, mut courier) = (None, None);
    if member {
        let health = tokio::time::timeout(Duration::from_secs(5), Bao::new(SOCKET).health()).await;
        let health = match health {
            Ok(Ok(h)) => format!("{h:?}"),
            Ok(Err(f)) => f.text,
            Err(_) => "does not answer".into(),
        };
        openbao = Some((openbao_is_there()?, health));
        courier = courier_health(Path::new("/run/kermanich/courier.sock")).await.err().map(|f| f.text);
    }
    let f = rustix::fs::statvfs("/usr/local/lib").map_err(|e| fault(format!("/usr/local/lib: {e}")))?;
    Ok(Machine {
        name: member::installation().map(|i| i.1).unwrap_or_default(),
        cpu: std::env::consts::ARCH.into(),
        member,
        services: if member { part(Part::Services)? } else { None },
        agent: part(Part::Agent)?,
        units,
        openbao,
        courier,
        free_mib: (f.f_bavail * f.f_frsize) >> 20,
        holders: holders(),
    })
}

fn at(p: &Path) -> impl Fn(std::io::Error) -> Fault {
    let p = p.display().to_string();
    move |e| fault(format!("{p}: {e}"))
}
/// Keeps what is installed, completely or not at all.
fn keep(p: Part, old: &Manifest) -> Done {
    let to = p.before();
    if Manifest::read(&to)?.is_some_and(|b| b.id() == old.id()) {
        // Kept already, and an earlier try was cut off later. The programs may be mixed by now.
        return Ok(());
    }
    let tmp = to.with_extension("new");
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(tmp.join("units")).map_err(at(&tmp))?;
    for (name, b) in old.programs(folder_of(p), p.programs())? {
        write(&tmp.join(&name), &b, "root", "root", 0o755)?;
    }
    for u in p.units() {
        let file = format!("{u}.service");
        if let Some(b) = read_if_there(&Path::new(UNITS).join(&file))? {
            write(&tmp.join("units").join(file), &b, "root", "root", 0o644)?;
        }
    }
    write(&tmp.join(MANIFEST), old.text().as_bytes(), "root", "root", 0o644)?;
    // From here on a repetition knows what was installed, whatever lies in the folder of the programs.
    if to.exists() {
        fs::remove_dir_all(&to).map_err(at(&to))?;
    }
    fs::rename(&tmp, &to).map_err(at(&to))?;
    write(&p.installed(), old.text().as_bytes(), "root", "root", 0o644)?;
    Ok(())
}

/// Puts one part of the bundle in `from` into place, and waits until it runs.
pub async fn replace(p: Part, from: &Path, say: &mut (dyn FnMut(String) + Send)) -> Done {
    let o = Options { from: Some(from.to_owned()), ..Options::default() };
    let mut s = Setup { o, say, restart: vec![], here: member::Here::read()?, restored: None };
    s.machine()?;
    let _lock = alone()?;
    if p == Part::Secrets {
        s.openbao_program()?;
        if stale("openbao") {
            s.restarts("openbao")?;
        }
        s.enable("openbao")?;
        wait_for(&Bao::new(SOCKET), &[Health::Standby, Health::Active], 180).await?;
        return Ok(());
    }
    let new = Manifest::read(from)?
        .ok_or_else(|| fault(format!("{} is missing", from.join(MANIFEST).display())))?;
    if new.cpu != std::env::consts::ARCH {
        return Err(fault(format!("these programs are for {}, and this machine is not", new.cpu)));
    }
    let programs = new.programs(from, p.programs())?;
    let Some(old) = installed(p)? else {
        return Err(fault(format!("there is no {} here to replace", p.name())));
    };
    if !old.program.works_with(&new.program) {
        return Err(fault(format!("{} cannot follow {} directly", new.program.name, old.program.name)));
    }
    let member = Path::new(LIB).join("kermanich-core").exists();
    if p == Part::Services {
        s.packages()?;
        s.users()?;
        s.folders()?;
    }
    make_folder(Path::new(LIB), "root", "root", 0o755)?;
    if old.id() != new.id() {
        keep(p, &old)?;
    }
    let changes = s.put(folder_of(p), programs)?;
    if member {
        s.units(&p.units())?;
        mark_store()?;
    }
    write(&p.installed(), new.text().as_bytes(), "root", "root", 0o644)?;
    s.begin(p, member, changes).await
}

/// Puts the programs from before into place again.
pub async fn back(p: Part, say: &mut (dyn FnMut(String) + Send)) -> Done {
    let mut s =
        Setup { o: Options::default(), say, restart: vec![], here: member::Here::read()?, restored: None };
    s.machine()?;
    let _lock = alone()?;
    let from = p.before();
    let old = Manifest::read(&from)?.ok_or_else(|| fault(format!("{} is not there", from.display())))?;
    let programs = old.programs(&from, p.programs())?;
    let changes = s.put(folder_of(p), programs)?;
    let mut reload = false;
    for e in fs::read_dir(from.join("units")).map_err(at(&from))?.flatten() {
        let b = fs::read(e.path()).map_err(at(&e.path()))?;
        reload |= write(&Path::new(UNITS).join(e.file_name()), &b, "root", "root", 0o644)?;
    }
    if reload {
        command(Command::new("systemctl").arg("daemon-reload"))?;
    }
    write(&p.installed(), old.text().as_bytes(), "root", "root", 0o644)?;
    s.begin(p, Path::new(LIB).join("kermanich-core").exists(), changes || reload).await?;
    fs::remove_dir_all(&from).map_err(at(&from))
}
/// After `finish` nobody may go back, so nothing is kept for it.
pub fn tidy() -> Done {
    for d in ["before", "incoming"] {
        let d = Path::new(LIB).join(d);
        if d.exists() {
            fs::remove_dir_all(&d).map_err(at(&d))?;
        }
    }
    Ok(())
}

impl Setup<'_> {
    /// Returns whether a file changed.
    pub(crate) fn put(&mut self, to: &Path, programs: Vec<(String, Vec<u8>)>) -> Result<bool, Fault> {
        let mut any = false;
        for (name, b) in programs {
            if write(&to.join(&name), &b, "root", "root", 0o755)? {
                any = true;
                self.changed(to.join(name).display());
            }
        }
        Ok(any)
    }
    async fn begin(&mut self, p: Part, member: bool, changed: bool) -> Done {
        for u in p.units() {
            // Also when an earlier try ended between the files and here.
            if changed || stale(u) {
                self.restarts(u)?;
            }
        }
        if member {
            return self.start().await;
        }
        self.enable("kermanich-node")?;
        tokio::time::sleep(Duration::from_secs(3)).await;
        match is_active("kermanich-node") {
            true => Ok(()),
            false => Err(fault("kermanich-node does not stay up").fix("journalctl -u kermanich-node -n 50")),
        }
    }
}
