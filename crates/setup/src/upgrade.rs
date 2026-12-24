//! What `kermanich upgrade` does on one machine: look, replace one part, or take it back. Every step can be
//! cut off anywhere and repeated.
use crate::{bundle::*, files::*, units::LIB, *};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, net::Ipv4Addr};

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

/// How the way back of the last upgrade ended. Without this note nobody could tell the two from each other later: in
/// both cases nothing from before is kept any more.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Way {
    /// `back` brought the programs from before.
    Used,
    /// `finish` gave them up.
    Finished,
}
const WAY: &str = "way-back.json";
impl Way {
    fn write(self) -> Done {
        let text = serde_json::to_vec(&self).map_err(|e| fault(e.to_string()))?;
        write(&Path::new(LIB).join(WAY), &text, "root", "root", 0o644).map(drop)
    }
    /// It only makes a message better, so a damaged one counts as none.
    fn read() -> Option<Way> {
        serde_json::from_slice(&fs::read(Path::new(LIB).join(WAY)).ok()?).ok()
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
    /// Its OpenBao says `Active` or `Standby` and sees no member that leads. With the members of which it gets no answer.
    #[serde(default)]
    pub cut_off: Option<Vec<Ipv4Addr>>,
    /// `None`: well.
    pub courier: Option<String>,
    pub free_mib: u64,
    /// Processes that hold copies, with the moment of their start.
    pub holders: BTreeMap<u32, u64>,
    /// Its pages are signed by a root of its own, as before there was one for the whole installation.
    #[serde(default)]
    pub own_root: bool,
    /// It belongs to an installation for tests. `false` also when nobody knows.
    #[serde(default)]
    pub test: bool,
    /// What an upgrade that is not finished has to bring here.
    #[serde(default)]
    pub awaits: Option<Awaits>,
    /// `None` also while the way back is open.
    #[serde(default)]
    pub way: Option<Way>,
}
const DATA: &str = "/var/lib/kermanich-node";
/// Whether this machine has signed pages and its agent is of a release from before the common root.
pub fn has_root_of_before() -> bool {
    root_of_before(Path::new(DATA))
}
fn root_of_before(data: &Path) -> bool {
    data.join("edge/ca.key").exists() && !data.join("edge/ca.crt").exists()
}
/// An agent from before the common root writes its own into this file only if the file is not there. If this machine
/// has never signed, the file has the common root alone, and that agent would sign with one that nobody can find.
fn root_for_before(data: &Path) -> std::io::Result<()> {
    if data.join("edge/ca.key").try_exists()? {
        return Ok(());
    }
    match fs::remove_file(data.join("edge-ca.pem")) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}
/// Written on every machine before the first program is replaced. So an upgrade that broke off is seen also where no
/// other machine has the same programs to compare with.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Awaits {
    pub name: String,
    /// Of the bundle for its processor.
    pub id: String,
    /// Why a person began it without a good backup, until the audit log has that.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub without_backup: Option<String>,
}
const AWAITS: &str = "awaits.json";
/// `None`: the way back has begun, so nothing new is to come.
pub fn expect(what: Option<Awaits>) -> Done {
    expect_in(Path::new(LIB), what)
}
fn expect_in(lib: &Path, what: Option<Awaits>) -> Done {
    let p = lib.join(AWAITS);
    match what {
        Some(a) => {
            let b = serde_json::to_vec(&a).map_err(|e| fault(e.to_string()))?;
            crate::files::write(&p, &b, "root", "root", 0o644).map(drop)
        }
        None => gone(&p),
    }
}
/// A note that nobody can read fits nothing, so the upgrade is not finished until the same one has written it anew.
fn awaited(lib: &Path) -> Result<Option<Awaits>, Fault> {
    let p = lib.join(AWAITS);
    let Some(b) = read_if_there(&p)? else { return Ok(None) };
    let unread = |_| Awaits {
        name: format!("what {} says, which nobody can read", p.display()),
        id: String::new(),
        without_backup: None,
    };
    Ok(Some(serde_json::from_slice(&b).unwrap_or_else(unread)))
}
fn gone(p: &Path) -> Done {
    match fs::remove_file(p) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(at(p)(e)),
        _ => Ok(()),
    }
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

/// Not from the courier: before an upgrade it can be one that does not know the question.
async fn no_leader(health: Health) -> bool {
    let Ok(key) = LoginKey::load(Path::new(LOGIN)) else { return false };
    key.somebody_leads(&Bao::new(SOCKET), health).await.is_err_and(|f| f.code == NO_LEADER)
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
    let (mut openbao, mut cut_off, mut courier) = (None, None, None);
    if member {
        let health = tokio::time::timeout(Duration::from_secs(5), Bao::new(SOCKET).health()).await;
        if let Ok(Ok(h @ (Health::Active | Health::Standby))) = &health
            && no_leader(*h).await
        {
            cut_off = Some(member::silent().unwrap_or_default());
        }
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
        cut_off,
        courier,
        free_mib: (f.f_bavail * f.f_frsize) >> 20,
        holders: holders(),
        own_root: has_root_of_before(),
        test: member::mode().is_ok_and(|m| m.is_test()),
        awaits: awaited(Path::new(LIB))?,
        way: Way::read(),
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
    // From here on there is a way back again.
    match fs::remove_file(Path::new(LIB).join(WAY)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(at(Path::new(WAY))(e)),
        _ => {}
    }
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
fn gobgp(from: &Path) -> Done {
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

/// Makes the backups of volumes. As its makers publish it, unpacked: processor, name of it there, SHA-256 of the program.
const RESTIC: &str = "0.20.0";
const RESTIC_SUMS: [(&str, &str, &str); 2] = [
    ("x86_64", "amd64", "c109579d3a1a4d26094bef5400ac5645fceb1043414c05f51b8fb48272001c72"),
    ("aarch64", "arm64", "763416877dfa22cd26ac032b9cf45ea3f3363c6dad1070fa97044e4b7cf90e7b"),
];
/// The one for that processor in this folder, if it is there.
pub fn restic_program(folder: &Path, cpu: &str) -> Option<PathBuf> {
    let (_, arch, _) = RESTIC_SUMS.iter().find(|s| s.0 == cpu)?;
    Some(folder.join(format!("restic_{RESTIC}_linux_{arch}"))).filter(|p| p.is_file())
}
/// The agent and the courier start it from here. Without it all but the backups of volumes works, so programs that were
/// built by hand do not need it.
fn restic(from: &Path, cpu: &str, to: &Path) -> Done {
    let Some(p) = restic_program(from, cpu) else { return Ok(()) };
    let b = fs::read(&p).map_err(at(&p))?;
    if !RESTIC_SUMS.iter().any(|s| s.0 == cpu && s.2 == sha256(&b)) {
        let text = format!("{} is not restic {RESTIC} as its makers published it", p.display());
        return Err(fault(text).fix("take the archive of the release again, or remove this file"));
    }
    make_folder(to, "root", "root", 0o755)?;
    write(&to.join("restic"), &b, "root", "root", 0o755).map(drop)
}
/// Without it the agent asks the registry.
fn proxy(from: &Path, to: &Path) -> Done {
    match read_if_there(&from.join(PROXY))? {
        Some(b) => write(&to.join(PROXY), &b, "root", "root", 0o644).map(drop),
        None => Ok(()),
    }
}
/// What others made and lies beside ours, except OpenBao, which only members need.
pub(crate) fn others(from: &Path) -> Done {
    gobgp(from)?;
    make_folder(Path::new(LIB), "root", "root", 0o755)?;
    proxy(from, Path::new(LIB))?;
    restic(from, std::env::consts::ARCH, &Path::new(LIB).join("restic"))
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
        others(from)?;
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
    if p == Part::Agent {
        root_for_before(Path::new(DATA)).map_err(at(Path::new(DATA)))?;
    }
    s.begin(p, Path::new(LIB).join("kermanich-core").exists(), changes || reload).await?;
    // First the note: if it ends between the two, the same command goes back once more.
    Way::Used.write()?;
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
    expect(None)?;
    Way::Finished.write()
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
    use super::*;

    #[test]
    fn an_agent_from_before_can_show_its_root_again() {
        let d = std::env::temp_dir().join(format!("kermanich-root-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(d.join("edge")).unwrap();
        let people = d.join("edge-ca.pem");
        root_for_before(&d).unwrap();
        fs::write(&people, "common").unwrap();
        root_for_before(&d).unwrap();
        assert!(!people.exists() && !root_of_before(&d), "it has signed nothing");
        fs::write(&people, "common and own").unwrap();
        fs::write(d.join("edge/ca.key"), "key").unwrap();
        root_for_before(&d).unwrap();
        assert!(people.exists() && root_of_before(&d));
        fs::write(d.join("edge/ca.crt"), "own").unwrap();
        assert!(!root_of_before(&d), "the new agent has been here");
        fs::remove_dir_all(&d).unwrap();
    }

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
    #[test]
    fn a_note_that_cannot_be_read_is_not_taken_for_none() {
        let d = std::env::temp_dir().join(format!("kerm-awaits-{}", std::process::id()));
        fs::create_dir_all(&d).unwrap();
        assert_eq!(awaited(&d).unwrap(), None);
        let a = Awaits {
            name: "0.2.1".into(),
            id: "ab".into(),
            without_backup: Some("it is a \"drill\"".into()),
        };
        fs::write(d.join(AWAITS), serde_json::to_vec(&a).unwrap()).unwrap();
        assert_eq!(awaited(&d).unwrap(), Some(a));
        fs::write(d.join(AWAITS), r#"{"name": "0.2"#).unwrap();
        assert_eq!(awaited(&d).unwrap().unwrap().id, "");
        expect_in(&d, None).unwrap();
        expect_in(&d, None).unwrap();
        assert_eq!(awaited(&d).unwrap(), None);
        fs::remove_dir_all(d).unwrap();
    }
    /// Whatever else lies there under its name is not started as root one day.
    #[test]
    fn only_the_published_restic_is_put_into_place() {
        let d = std::env::temp_dir().join(format!("kerm-restic-{}", std::process::id()));
        let (from, to) = (d.join("from"), d.join("to"));
        fs::create_dir_all(&from).unwrap();
        let put = || restic(&from, "x86_64", &to);
        put().expect("programs built by hand come without it");
        fs::write(from.join("restic_0.20.0_linux_arm64"), "for the other processor").unwrap();
        put().unwrap();
        fs::write(from.join("restic_0.20.0_linux_amd64"), "something else").unwrap();
        assert!(put().unwrap_err().text.contains("is not restic 0.20.0"));
        assert!(!to.exists(), "nothing was written");
        fs::remove_dir_all(d).unwrap();
    }
}
