//! `kermanich release`, and where `setup` and `upgrade` get their programs: from a signed release, which is
//! downloaded or lies in a folder, or from a folder that a person built and that nobody has signed.
use crate::{Out, show::clean, usage};
use clap::{Args, Subcommand};
use kermanich_proto::{
    Fault,
    version::{NAME, RELEASED},
};
use kermanich_release::{
    Folder, Index, Registry, Release, Seen, Store, Trust, Version, Where, check_proxy, cli_file, fetch_proxy,
    from_mirror, here, platform, proxy_file, server_file,
};
use std::{
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::Command,
};

/// Downloads of root. What lies there is checked each time before it is used.
const CACHE: &str = "/var/cache/kermanich/releases";
/// Names of the servers that a release is for.
const SERVERS: [&str; 2] = ["linux-amd64", "linux-arm64"];

#[derive(Args, Clone, Default)]
pub struct Source {
    /// This release and no other, such as 0.3.1.
    #[arg(long = "version", value_name = "VERSION")]
    pub version: Option<Version>,
    /// Get releases from this address instead, which has `index.txt` and folders such as `v0.3.1`. It need not
    /// be trusted: signatures are checked in any case.
    #[arg(long, value_name = "ADDRESS", env = "KERMANICH_MIRROR")]
    pub mirror: Option<String>,
    /// The programs in --from were built by you, and nobody has signed them.
    #[arg(long)]
    pub unsigned: bool,
}
#[derive(Subcommand)]
pub enum ReleaseCommand {
    /// Which releases there are, and which were taken back.
    List {
        #[arg(long, value_name = "ADDRESS", env = "KERMANICH_MIRROR")]
        mirror: Option<String>,
    },
    /// Download a release and check it, for machines without internet: `setup --from` and `upgrade --from` take
    /// the folder.
    Get {
        /// Such as 0.3.1. Without it the newest.
        version: Option<Version>,
        /// Kind of machine: linux-amd64 or linux-arm64. Can be repeated. Without it both.
        #[arg(long = "for", value_name = "KIND", value_parser = SERVERS)]
        kinds: Vec<String>,
        /// Folder in which a folder `v<version>` is made.
        #[arg(long)]
        to: PathBuf,
        /// Also the command line alone, for this kind: linux-amd64, linux-arm64, macos-amd64 or macos-arm64.
        /// Can be repeated.
        #[arg(long = "cli", value_name = "KIND")]
        cli: Vec<String>,
        /// Also the S3 server that `kermanich backup-server setup` installs, for the same kinds of machines.
        #[arg(long)]
        backup_server: bool,
        #[arg(long, value_name = "ADDRESS", env = "KERMANICH_MIRROR")]
        mirror: Option<String>,
        /// Fetch the image of the proxy (Envoy) here instead of Docker Hub, such as
        /// registry.example.com/docker-hub. It need not be trusted: every part is checked. One that wants a login
        /// does not work yet (planned).
        #[arg(long, value_name = "ADDRESS", env = "KERMANICH_REGISTRY")]
        registry: Option<String>,
    },
    /// Check the signature of a release in a folder, and every file of it that lies there.
    Check { folder: PathBuf },
}

fn fault(t: impl Into<String>) -> Fault {
    Fault::new("Release", t)
}
fn say(l: String) {
    eprintln!("{}", clean(&l));
}
/// As this release calls it, which may bring another version than this program knows.
fn s3_server(r: &Release, kind: &str) -> Result<String, Fault> {
    let end = if kind.ends_with("amd64") { "_Linux_x86_64.tar.gz" } else { "_Linux_arm64.tar.gz" };
    let mut names = r.files.iter().map(|e| &e.name);
    let n = names.find(|n| n.starts_with("versitygw_") && n.ends_with(end));
    n.cloned().ok_or_else(|| fault(format!("release {} brings no S3 server for {kind} along", r.version)))
}
fn today() -> String {
    jiff::Timestamp::now().strftime("%Y-%m-%d").to_string()
}
fn seen() -> Result<Seen, Fault> {
    // The machine remembers for all, and other people for themselves.
    let folder = match rustix::process::geteuid().is_root() {
        true => "/var/lib/kermanich-releases".into(),
        false => crate::remote::folder()?,
    };
    Ok(Seen::new(&folder))
}
fn trust() -> Result<Trust, Fault> {
    Ok(Trust::built_in()?.without(&seen()?.ended()?))
}
fn index(from: &Where) -> Result<Index, Fault> {
    from.index(&trust()?, &seen()?, &today())
}
fn cache() -> Result<PathBuf, Fault> {
    match rustix::process::geteuid().is_root() {
        true => Ok(CACHE.into()),
        false => Ok(crate::remote::folder()?.join("releases")),
    }
}
/// With a version that a person names, a list that is out of date is no reason to stop. One that says that this
/// version was taken back is.
fn allowed(from: &Where, v: Version) -> Result<(), Fault> {
    match index(from) {
        Ok(i) => i.allows(v),
        Err(f) => {
            say(format!("Nobody knows whether {v} was taken back: {}", f.text));
            Ok(())
        }
    }
}

pub fn run(c: ReleaseCommand, json: bool) -> Out {
    match c {
        ReleaseCommand::List { mirror } => {
            let i = index(&Where::new(mirror.as_deref())?)?;
            Ok((list(&i, json), 0))
        }
        ReleaseCommand::Get { version, kinds, to, cli, backup_server, mirror, registry } => {
            let registry = registry.as_deref().map(Registry::new).transpose()?;
            let from = Where::new(mirror.as_deref())?;
            let v = match version {
                Some(v) => allowed(&from, v).map(|()| v)?,
                None => index(&from)?.newest,
            };
            let kinds = if kinds.is_empty() { SERVERS.map(str::to_owned).to_vec() } else { kinds };
            let mut names: Vec<String> = kinds.iter().map(|k| server_file(v, k)).collect();
            names.extend(cli.iter().map(|k| cli_file(v, k)));
            let store = Store::new(to)?;
            let mut f = store.get(&from, &trust()?, v, &names, &mut say)?;
            if backup_server {
                let s3 = kinds.iter().map(|k| s3_server(&f.release, k)).collect::<Result<Vec<_>, _>>()?;
                f = store.get(&from, &trust()?, v, &s3, &mut say)?;
            }
            let at = f.at.display();
            if let Some(i) = &f.release.proxy {
                // Whoever has no Route can do without, so what is there is not in vain.
                fetch_proxy(i, registry.as_ref(), &kinds, &f.at, &mut say).map_err(|e| {
                    let rest = "is complete except for this image, and can be used. Without it no `Route` works on a machine without internet, and no service whose port says `protocol: http` or `grpc`";
                    Fault::new("Download", format!("the image of the proxy is missing: {}. Release {v} in {at} {rest}", e.text)).fix(e.fix)
                })?;
            }
            Ok((
                format!(
                    "Release {v} is in {at}, and its signature is good. On a server:\n\n  kermanich setup --from {at}\n"
                ),
                0,
            ))
        }
        ReleaseCommand::Check { folder } => {
            let f = Folder::open(&folder, &trust()?)?.ok_or_else(|| {
                fault(format!("{} has no release.txt, so nobody has signed it", folder.display()))
            })?;
            let there = f.there();
            for n in &there {
                f.read(n)?;
            }
            let r = &f.release;
            // Its makers give it out, so it is not in the list. The list has its digest.
            let (mut proxies, mut without) = (vec![], vec![]);
            for (i, k) in r.proxy.iter().flat_map(|i| f.servers().into_iter().map(move |k| (i, k))) {
                match proxy_of(&f, i, k)? {
                    Some(_) => proxies.push(proxy_file(k)),
                    None => without.push(k),
                }
            }
            if json {
                let v = serde_json::json!({"version": r.version.to_string(), "made": r.made, "compiler": r.compiler, "commits": r.commits, "checked": there});
                let mut v = v;
                v["proxy"] = serde_json::json!(proxies);
                return Ok((format!("{v:#}\n"), 0));
            }
            let mut t = format!("The signature of release {} of {} is good.\n", r.version, r.made);
            there.iter().for_each(|n| t += &format!("  {n}\n"));
            t += &format!(
                "{} of its {} files are here, and as they were signed.\n",
                there.len(),
                r.files.len()
            );
            proxies.iter().for_each(|n| t += &format!("The image of the proxy is here, unchanged: {n}\n"));
            without.iter().for_each(|k| {
                t += &format!(
                    "The image of the proxy for {k} is not here, so no Route works there without internet.\n"
                );
            });
            Ok((t, 0))
        }
    }
}
fn list(i: &Index, json: bool) -> String {
    if json {
        let back = i.withdrawn.iter().map(|w| {
            serde_json::json!({"version": w.version.to_string(), "why": w.why, "use": w.instead.to_string()})
        });
        let v = serde_json::json!({
            "newest": i.newest.to_string(), "until": i.until, "takenBack": back.collect::<Vec<_>>(),
            "versions": i.versions.iter().map(Version::to_string).collect::<Vec<_>>(),
        });
        return format!("{v:#}\n");
    }
    let mut all = i.versions.clone();
    all.sort();
    let mut t = String::new();
    for v in all.iter().rev() {
        t += &match i.is_withdrawn(*v) {
            Some(w) => format!("{v}  taken back: {}. Use {}\n", clean(&w.why), w.instead),
            None if *v == i.newest => format!("{v}  newest\n"),
            None => format!("{v}\n"),
        };
    }
    t + &format!("\nThis program has {}.\n", kermanich_proto::version::shown())
}

/// Programs that `setup` and `upgrade` may install, one folder for each kind of processor.
pub struct Programs {
    pub folders: Vec<PathBuf>,
    /// What we have unpacked.
    work: Option<PathBuf>,
    /// Who vouches for them. Every machine keeps it, for `doctor`.
    pub origin: String,
}
const NOBODY: &str = "nobody has signed them";
impl Programs {
    pub fn none() -> Programs {
        Programs { folders: vec![], work: None, origin: String::new() }
    }
    /// They are in place, so the copies are not needed any more. Leaving them behind harms nobody.
    pub fn done(self) {
        if let Some(w) = self.work {
            let _ = std::fs::remove_dir_all(w);
        }
    }
}
/// A build that is no release comes with programs that nobody signed. Whoever runs it as root trusts them already.
/// A released one takes others only if a person says so.
fn strict() -> bool {
    RELEASED.is_some() || option_env!("KERMANICH_TEST_KEYS").is_some() || cfg!(debug_assertions)
}
/// Looks at a folder that a person named. A signed one is unpacked, and if it has another version than this
/// program, that version goes on.
pub fn open(from: &Path, s: &Source) -> Result<Programs, Fault> {
    let Some(f) = Folder::open(from, &trust()?)? else {
        if strict() && !s.unsigned {
            return Err(fault(format!("nobody has signed the programs in {}", from.display())).fix(
                "take a release (kermanich release get), or add --unsigned if you built them yourself",
            ));
        }
        say(format!("Nobody has signed the programs in {}", from.display()));
        return Ok(Programs { folders: vec![from.into()], work: None, origin: NOBODY.into() });
    };
    unpacked(&f, s)
}
/// The file with the image of the proxy for this kind of machine, checked. `None`: it is not there.
fn proxy_of(f: &Folder, image: &str, kind: &str) -> Result<Option<PathBuf>, Fault> {
    let p = f.at.join(proxy_file(kind));
    match p.is_file() {
        true => check_proxy(&p, image, kind).map(|()| Some(p)),
        false => Ok(None),
    }
}
fn unpacked(f: &Folder, s: &Source) -> Result<Programs, Fault> {
    let v = f.release.version;
    if let Some(w) = s.version.filter(|w| *w != v) {
        return Err(usage(format!("{} has release {v}, not {w}", f.at.display())));
    }
    say(format!("Release {v}: the signature is good"));
    let kinds = f.servers();
    if kinds.is_empty() {
        return Err(fault(format!("{} has no programs for servers", f.at.display()))
            .fix(format!("kermanich release get {v} --to <folder>")));
    }
    // Not in the folder itself, which may be somebody else's or cannot be written.
    let work = cache()?.join("unpacked");
    let mut folders = vec![];
    for k in kinds {
        let to = work.join(k);
        f.unpack(&server_file(v, k), &to)?;
        if let Some(i) = &f.release.proxy
            && let Some(p) = proxy_of(f, i, k)?
        {
            let new = to.join(kermanich_setup::PROXY);
            std::fs::copy(&p, &new).map_err(|e| fault(format!("{}: {e}", new.display())))?;
        }
        folders.push(to);
    }
    Ok(Programs {
        folders,
        work: Some(work),
        origin: format!("release {v} of {}, signature checked", f.release.made),
    })
}
/// Goes on as the program of that release, because only it knows its own steps.
fn hand_over(p: &Programs, folder: &Path) -> Fault {
    let kind = here();
    let Some(own) = p.folders.iter().find(|f| f.ends_with(&kind)) else {
        return fault(format!("this release has no programs for {kind}, where you run this command"))
            .fix("run it on one of the servers");
    };
    let mut c = Command::new(own.join("kermanich"));
    c.args(without_source(std::env::args().skip(1))).arg("--from").arg(folder);
    fault(format!("cannot start {}: {}", own.join("kermanich").display(), c.exec()))
}
/// The same words, without those that say where to get the programs.
fn without_source(all: impl Iterator<Item = String>) -> Vec<String> {
    let (mut out, mut skip) = (vec![], false);
    for a in all {
        let ours = ["--version", "--mirror", "--from"];
        if std::mem::take(&mut skip) {
            continue;
        }
        if ours.contains(&a.as_str()) {
            skip = true;
        } else if !ours.iter().any(|o| a.strip_prefix(o).is_some_and(|r| r.starts_with('=')))
            && a != "--unsigned"
        {
            out.push(a);
        }
    }
    out
}
fn this() -> Version {
    NAME.parse().expect("checked when it was compiled")
}
/// Puts the programs of `v` for these kinds into the cache.
fn download(s: &Source, v: Version, kinds: &[String]) -> Result<Folder, Fault> {
    let from = Where::new(s.mirror.as_deref())?;
    allowed(&from, v)?;
    let names: Vec<String> = kinds.iter().map(|k| server_file(v, k)).collect();
    let f = Store::new(cache()?)?.get(&from, &trust()?, v, &names, &mut say)?;
    // Whoever has a mirror may have it because these machines do not reach the internet.
    if let (Some(_), Some(i)) = (&s.mirror, &f.release.proxy) {
        for k in kinds {
            if let Err(e) = from_mirror(&from, v, i, k, &f.at) {
                say(format!(
                    "The mirror does not give out the image of the proxy, so the machines ask Docker Hub for it: {}",
                    e.text
                ));
            }
        }
    }
    Ok(f)
}

/// `None`: everything is installed already, and `setup` only looks at the rest.
pub fn for_setup(s: &Source, from: Option<&Path>) -> Result<Option<Programs>, Fault> {
    let (p, folder) = match from {
        Some(f) => (open(f, s)?, f.to_owned()),
        None if s.version.is_none() && kermanich_setup::is_installed() => return Ok(None),
        None => {
            let v = match (s.version, RELEASED) {
                (Some(v), _) => v,
                (None, Some(_)) => this(),
                (None, None) => {
                    return Err(fault(
                        "this program is no release, so it does not know which programs belong to it",
                    )
                    .fix("--version <version> to get a release, or --from <folder> with the programs"));
                }
            };
            let f = download(s, v, &[here()])?;
            (unpacked(&f, s)?, f.at)
        }
    };
    let kind = here();
    let own = p.folders.iter().find(|f| f.ends_with(&kind)).cloned();
    if p.work.is_some() {
        let own = own.ok_or_else(|| fault(format!("{} has no programs for {kind}", folder.display())))?;
        let is = kermanich_setup::bundle::Manifest::read(&own)?.map(|m| m.program.name);
        if is.as_deref() != Some(NAME) {
            return Err(hand_over(&p, &folder));
        }
        return Ok(Some(Programs { folders: vec![own], ..p }));
    }
    Ok(Some(p))
}
/// A file that lies beside the programs of a release, because few machines need it. Checked, and needs no installation.
pub fn beside(s: &Source, from: Option<&Path>, name: &str) -> Result<PathBuf, Fault> {
    if let Some(f) = from {
        let f = Folder::open(f, &trust()?)?.ok_or_else(|| {
            fault(format!("{} has no release.txt, so nobody has signed it", f.display()))
                .fix("take a release (kermanich release get)")
        })?;
        if let Some(w) = s.version.filter(|w| *w != f.release.version) {
            return Err(usage(format!("{} has release {}, not {w}", f.at.display(), f.release.version)));
        }
        return in_folder(&f, name);
    }
    let v = match (s.version, RELEASED) {
        (Some(v), _) => v,
        (None, Some(_)) => this(),
        (None, None) => {
            return Err(fault("this program is no release, so no files belong to it")
                .fix("--version <version> to take them from a release"));
        }
    };
    let from = Where::new(s.mirror.as_deref())?;
    allowed(&from, v)?;
    let f = Store::new(cache()?)?.get(&from, &trust()?, v, &[name.to_owned()], &mut say)?;
    in_folder(&f, name)
}
fn in_folder(f: &Folder, name: &str) -> Result<PathBuf, Fault> {
    f.read(name)?;
    Ok(f.at.join(name))
}
/// For the VM of `kermanich dev`: the folder with the programs for Linux on this processor, and who vouches for them.
pub fn for_dev(s: &Source, from: Option<&Path>) -> Result<(PathBuf, String), Fault> {
    let kind = platform("linux", std::env::consts::ARCH);
    let p = match (from, s.version, RELEASED) {
        (Some(f), ..) => open(f, s)?,
        (None, Some(v), _) => unpacked(&download(s, v, std::slice::from_ref(&kind))?, s)?,
        (None, None, Some(_)) => unpacked(&download(s, this(), std::slice::from_ref(&kind))?, s)?,
        (None, None, None) => {
            return Err(fault("this program is no release, so it does not know which programs belong to it")
                .fix("--version <version> to get a release, or --from <folder> with programs for Linux"));
        }
    };
    let own = p.folders.iter().find(|f| p.work.is_none() || f.ends_with(&kind));
    let own = own.ok_or_else(|| fault(format!("there are no programs for {kind}")))?;
    Ok((own.clone(), p.origin.clone()))
}
/// `now`: the version that is installed, the lowest if there are several. `cpus`: of all machines.
pub fn for_upgrade(
    s: &Source,
    from: &[PathBuf],
    now: Version,
    cpus: &[String],
) -> Result<Option<Programs>, Fault> {
    if !from.is_empty() {
        let mut all = Programs::none();
        for f in from {
            let p = open(f, s)?;
            if p.work.is_some() && from.len() > 1 {
                return Err(usage("one folder with a release has the programs for all kinds of processors"));
            }
            all.folders.extend(p.folders);
            (all.work, all.origin) = (p.work, p.origin);
        }
        let other = |f: &PathBuf| {
            kermanich_setup::bundle::Manifest::read(f).map(|m| m.is_some_and(|m| m.program.name != NAME))
        };
        if all.work.is_some() && other(&all.folders[0])? {
            return Err(hand_over(&all, &from[0]));
        }
        return Ok(Some(all));
    }
    let v = match s.version {
        Some(v) => v,
        None => match index(&Where::new(s.mirror.as_deref())?)?.after(now) {
            Some(v) => v,
            None => return Ok(None),
        },
    };
    let mut kinds: Vec<String> = cpus.iter().map(|c| platform("linux", c)).collect();
    // This command goes on as the new one.
    kinds.push(here());
    kinds.retain(|k| SERVERS.contains(&k.as_str()));
    kinds.sort();
    kinds.dedup();
    let f = download(s, v, &kinds)?;
    let p = unpacked(&f, s)?;
    match v == this() {
        true => Ok(Some(p)),
        false => Err(hand_over(&p, &f.at)),
    }
}
/// What is newer than `now`, and whether `now` was taken back.
pub fn news(s: &Source, now: Version) -> Result<String, Fault> {
    let i = index(&Where::new(s.mirror.as_deref())?)?;
    let mut t = match i.after(now) {
        Some(v) => {
            format!("{v} can follow {now}. The newest is {}.\n\n  kermanich upgrade --plan\n", i.newest)
        }
        None => format!("{now} is installed, and there is nothing newer.\n"),
    };
    if let Err(f) = i.allows(now) {
        t = format!("{}. {}\n\n{t}", f.text, f.fix);
    }
    Ok(t)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn the_next_program_gets_the_same_words() {
        let words = |t: &str| without_source(t.split(' ').map(str::to_owned));
        assert_eq!(
            words("upgrade --version 0.3.0 --yes --mirror=http://x --unsigned --at n1=h"),
            ["upgrade", "--yes", "--at", "n1=h"]
        );
        assert_eq!(words("setup --from /x --installation from"), ["setup", "--installation", "from"]);
    }
}
