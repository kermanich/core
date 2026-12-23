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
                AWS[0],
                AWS[1],
                AWS[2],
            ],
            Part::Agent => &["kermanich-node", "kermanich-hold", IMAGES],
        }
    }
    /// Those that a bundle has: the parts for AWS and the images were not in older ones.
    pub fn programs_in(self, m: &Manifest) -> Vec<&'static str> {
        let has = |p: &&str| !may_lack(p) || m.sums.contains_key(*p);
        self.programs().iter().copied().filter(has).collect()
    }
    fn units(self) -> Vec<&'static str> {
        let mine = |u: &units::Unit| match self {
            Part::Secrets => u.name == "openbao",
            p => p.programs().contains(&u.program) && u.is_installed(),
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

pub(crate) fn agent_folder() -> &'static Path {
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
        // `kermanich` itself is on every machine, also on one that only runs programs.
        None if folder_of(p).join(p.programs()[usize::from(p == Part::Services)]).exists() => {
            Manifest::of(folder_of(p), Program::default(), p.programs()).map(Some)
        }
        None => Ok(None),
    }
}
/// Of what is installed here, if anything.
pub(crate) fn program() -> Result<Option<Program>, Fault> {
    let services =
        if Path::new(LIB).join("kermanich-core").exists() { installed(Part::Services)? } else { None };
    Ok(match services {
        Some(m) => Some(m),
        // One of before setup knew such machines has its agent elsewhere, and no version to compare.
        None if Path::new(LIB).join("kermanich-node").exists() => installed(Part::Agent)?,
        None => None,
    }
    .map(|m| m.program))
}
const ORIGIN: &str = "origin";
pub(crate) fn write_origin(text: &str) -> Done {
    write(&Path::new(LIB).join(ORIGIN), text.as_bytes(), "root", "root", 0o644).map(drop)
}
/// Who vouched for the programs of this machine when they were installed. `None`: they are older than this question.
pub fn origin() -> Option<String> {
    fs::read_to_string(Path::new(LIB).join(ORIGIN)).ok()
}
/// A machine that `kermanich setup --join` has made, and that has no core.
fn is_plain() -> bool {
    let lib = Path::new(LIB);
    lib.join("kermanich").exists()
        && lib.join("kermanich-node").exists()
        && !lib.join("kermanich-core").exists()
}
/// The programs and notes of a member go, those of the agent stay.
pub(crate) fn only_agent() -> Done {
    let at = |p: PathBuf| move |e: std::io::Error| fault(format!("{}: {e}", p.display()));
    let services = Part::Services.programs().iter().filter(|p| **p != "kermanich");
    let mut all: Vec<PathBuf> = services.map(|p| Path::new(LIB).join(p)).collect();
    all.push(Part::Services.installed());
    for p in all {
        match fs::remove_file(&p) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(at(p)(e)),
            _ => {}
        }
    }
    let before = Part::Services.before();
    match before.exists() {
        true => fs::remove_dir_all(&before).map_err(at(before)),
        false => Ok(()),
    }
}
/// Setup has put all programs of this bundle into place.
pub(crate) fn installs(m: &Manifest, parts: &[Part]) -> Done {
    for p in parts {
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
    let names = units::all().into_iter().filter(units::Unit::is_wanted).map(|u| u.name);
    let names = names.filter(|u| member || *u == "kermanich-node");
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
    for (name, b) in old.programs(folder_of(p), &p.programs_in(old))? {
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

/// Which GoBGP this archive for `cpu` is, such as `4.12.0`.
fn gobgp_version<'a>(name: &'a str, cpu: &str) -> Option<&'a str> {
    let (v, is) = name.strip_prefix("gobgp_")?.strip_suffix(".tar.gz")?.split_once("_linux_")?;
    let cpu = if cpu == "x86_64" { "amd64" } else { "arm64" };
    let good = !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit() || b == b'.') && !v.contains("..");
    (good && is == cpu).then_some(v)
}
/// Archives with GoBGP in this folder, for that processor.
pub fn gobgp_archives(folder: &Path, cpu: &str) -> Vec<PathBuf> {
    let all = fs::read_dir(folder).into_iter().flatten().flatten();
    all.filter(|e| gobgp_version(&e.file_name().to_string_lossy(), cpu).is_some()).map(|e| e.path()).collect()
}
/// Lays the archive where the agent looks for it before it downloads one, which it does only if this machine
/// announces addresses. The agent checks what is in it.
pub(crate) fn gobgp(from: &Path) -> Done {
    for p in gobgp_archives(from, std::env::consts::ARCH) {
        let name = p.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let Some(v) = gobgp_version(&name, std::env::consts::ARCH) else { continue };
        let dir = Path::new("/var/lib/kermanich-node").join(format!("gobgp-{v}"));
        let to = dir.join(&name);
        if !to.exists() {
            make_folder(&dir, "root", "root", 0o755)?;
            let b = fs::read(&p).map_err(at(&p))?;
            write(&to, &b, "root", "root", 0o644)?;
        }
    }
    Ok(())
}

/// Puts one part of the bundle in `from` into place, and waits until it runs.
pub async fn replace(p: Part, from: &Path, origin: &str, say: &mut (dyn FnMut(String) + Send)) -> Done {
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
    let programs = new.programs(from, &p.programs_in(&new))?;
    let Some(old) = installed(p)? else {
        return Err(fault(format!("there is no {} here to replace", p.name())));
    };
    if !old.program.works_with(&new.program) {
        return Err(fault(format!("{} cannot follow {} directly", new.program.name, old.program.name)));
    }
    let member = Path::new(LIB).join("kermanich-core").exists();
    if p == Part::Services && Path::new(units::ACCOUNTS).exists() && !new.sums.contains_key(AWS[0]) {
        return Err(fault("an account of AWS is connected, and these programs have no part for AWS"));
    }
    if p == Part::Services {
        s.packages()?;
        s.users()?;
        s.folders()?;
    }
    make_folder(Path::new(LIB), "root", "root", 0o755)?;
    if old.id() != new.id() {
        keep(p, &old)?;
    }
    if p == Part::Agent {
        gobgp(from)?;
    }
    let changes = s.put(folder_of(p), programs)?;
    if p == Part::Agent && is_plain() {
        // It has no services that would bring this program. The new one runs now: `kermanich upgrade` sent it.
        let me =
            std::env::current_exe().and_then(fs::read).map_err(|e| fault(format!("this program: {e}")))?;
        s.put(Path::new(LIB), vec![("kermanich".into(), me)])?;
        s.agent_units()?;
    }
    if member {
        s.without_aws(p, &new)?;
        s.units(&p.units())?;
        mark_store()?;
    }
    write(&p.installed(), new.text().as_bytes(), "root", "root", 0o644)?;
    write_origin(origin)?;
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
    let programs = old.programs(&from, &p.programs_in(&old))?;
    let changes = s.put(folder_of(p), programs)?;
    s.without_aws(p, &old)?;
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
    /// Takes the parts for AWS away that this bundle does not have. Nothing in an account changes: without the
    /// engine nobody looks after it, and the core says so.
    fn without_aws(&mut self, p: Part, m: &Manifest) -> Done {
        if p != Part::Services {
            return Ok(());
        }
        for name in AWS.iter().filter(|n| !m.sums.contains_key(**n)) {
            let file = Path::new(LIB).join(name);
            if !file.exists() {
                continue;
            }
            if let Some(u) = units::all().iter().find(|u| u.program == *name) {
                let unit = Path::new(UNITS).join(format!("{}.service", u.name));
                if unit.exists() {
                    command(Command::new("systemctl").args(["disable", "--now", "--quiet", u.name]))?;
                    fs::remove_file(&unit).map_err(at(&unit))?;
                    command(Command::new("systemctl").arg("daemon-reload"))?;
                }
            }
            fs::remove_file(&file).map_err(at(&file))?;
            self.changed(format!("{} is gone: this release does not have it", file.display()));
        }
        Ok(())
    }
    /// Returns whether a file changed.
    pub(crate) fn put(&mut self, to: &Path, programs: Vec<(String, Vec<u8>)>) -> Result<bool, Fault> {
        let mut any = false;
        for (name, b) in programs {
            let mode = if is_plain_file(&name) { 0o644 } else { 0o755 };
            if write(&to.join(&name), &b, "root", "root", mode)? {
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

#[cfg(test)]
mod tests {
    use super::gobgp_version;

    #[test]
    fn only_an_archive_for_this_processor_counts() {
        assert_eq!(gobgp_version("gobgp_4.12.0_linux_amd64.tar.gz", "x86_64"), Some("4.12.0"));
        assert_eq!(gobgp_version("gobgp_4.12.0_linux_amd64.tar.gz", "aarch64"), None);
        // The version becomes the name of a folder.
        for odd in
            ["gobgp_.._linux_arm64.tar.gz", "gobgp_4/1_linux_arm64.tar.gz", "gobgp__linux_arm64.tar.gz"]
        {
            assert_eq!(gobgp_version(odd, "aarch64"), None, "{odd}");
        }
    }
}
