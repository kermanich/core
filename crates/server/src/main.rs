//! `kermanich-core`: the store, the plans and the controllers behind two sockets. No options;
//! paths come from the environment.
mod doors;
mod files;
mod github;
mod leader;
mod members;
mod openbao;
mod others;
use doors::Doors;
use kermanich_control::{
    archive::{self, Archive},
    cloud::budget::Budgets,
    courier::PlacementFile,
    world::World,
};
use kermanich_proto::{
    Fault,
    client::Request,
    cloud::{BudgetReply, BudgetRequest},
    mode::Says,
    wire,
};
use kermanich_store::{DiskStore, Store as _};
use leader::Places;
use std::{
    env, fs, io,
    os::unix::fs::{FileTypeExt, PermissionsExt},
    path::{Path, PathBuf},
    process::ExitCode,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering::SeqCst},
    },
    time::Duration,
};
use tokio::{net::UnixListener, sync::watch};

fn path(variable: &str, default: &str) -> PathBuf {
    env::var_os(variable).map_or_else(|| default.into(), PathBuf::from)
}
fn installation(etc: &Path) -> Result<(String, Says), String> {
    let p = etc.join("installation.yaml");
    let name = p.display().to_string();
    let text = fs::read(&p).map_err(|e| format!("cannot read {name}: {e}"))?;
    let docs = kermanich_file::parse(&name, &text).map_err(|e| e.to_string())?;
    let found = docs.first().and_then(|d| d.value.get("installation")?.as_text().map(str::to_owned));
    let mode = docs.first().map_or(Says::Production, |d| Says::of_file(&d.value));
    Ok((found.filter(|s| !s.is_empty()).ok_or(format!("{name} has no `installation`"))?, mode))
}
/// Only a socket that an earlier run left is ever removed.
fn listen(p: &Path, mode: u32) -> Result<UnixListener, String> {
    let at = |e: io::Error| format!("cannot use {}: {e}", p.display());
    if fs::symlink_metadata(p).is_ok_and(|m| m.file_type().is_socket()) {
        fs::remove_file(p).map_err(at)?;
    }
    let l = UnixListener::bind(p).map_err(at)?;
    fs::set_permissions(p, fs::Permissions::from_mode(mode)).map_err(at)?;
    Ok(l)
}
/// Engines ask here before each call, and must not reach `client.sock`. So the socket belongs to their group.
/// Without that group, as in a test, everything has one user.
fn for_engines(socket: &Path) {
    let all = fs::read_to_string("/etc/group").unwrap_or_default();
    let group =
        all.lines().find_map(|l| l.strip_prefix("kermanich-engines:")?.split(':').nth(1)?.parse().ok());
    if let Some(g) = group
        && let Err(e) = std::os::unix::fs::chown(socket, None, Some(g))
    {
        eprintln!("core: engines cannot ask at {}, so they make one call a second: {e}", socket.display());
    }
}
/// Name for the audit log.
fn name_of(uid: u32) -> String {
    let all = fs::read_to_string("/etc/passwd").unwrap_or_default();
    let user = all.lines().find_map(|l| {
        let mut w = l.split(':');
        let name = w.next()?;
        (w.nth(1)?.parse() == Ok(uid)).then(|| name.to_owned())
    });
    user.unwrap_or_else(|| format!("user {uid}"))
}

/// The web console speaks for the people who signed in there. Nobody else may give another name.
fn on_behalf(caller: String, q: Request) -> Result<(String, Request), Fault> {
    let Request::As { person, request } = q else { return Ok((caller, q)) };
    let plain = !person.is_empty()
        && person.len() <= 64
        && person.chars().all(|c| c.is_alphanumeric() || "._-@ ".contains(c));
    if caller != "kermanich-ui"
        || !plain
        || matches!(*request, Request::As { .. } | Request::AsSignedIn { .. } | Request::SignIn(_))
    {
        return Err(Fault::new("NotAllowed", "only the web console asks for somebody else"));
    }
    Ok((format!("{person} (ui)"), *request))
}

async fn run() -> Result<(), String> {
    let run = path("KERMANICH_RUN", "/run/kermanich");
    let data = path("KERMANICH_DATA", "/var/lib/kermanich");
    let etc = path("KERMANICH_ETC", "/etc/kermanich");
    let here = members::Here::read(&etc, &data)?;
    let (installation, mode) = installation(&etc)?;

    // Without a package there are only the built-in types.
    kermanich_types::install_here(&etc, &path("KERMANICH_PROGRAMS", "/usr/local/lib/kermanich"))?;
    // Refused when another core runs, before anything is touched.
    let audit = data.join("audit");
    let archive = Archive::open(&audit, Archive::read_limits(&etc.join("audit.yaml"))?)
        .map_err(|e| format!("cannot use {}: {e}", audit.display()))?;
    let mut options = here.options().map_err(|e| e.to_string())?;
    options.keeper = Some(archive.clone());
    let store = DiskStore::open(&data, options).await;
    let store = store.map_err(|e| e.to_string())?;
    match std::fs::remove_file(data.join(members::NEW)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            return Err(format!("cannot remove {}: {e}", data.join(members::NEW).display()));
        }
        _ => {}
    }
    let client = listen(&run.join("client.sock"), 0o660)?;
    // One owner of the calls to each account, also when the lead of the cores comes and goes.
    let budgets = Budgets::new(World::real());
    let calls = listen(&run.join("budget.sock"), 0o660)?;
    for_engines(&run.join("budget.sock"));
    let asked = budgets.clone();
    let budget = wire::serve(calls, move |_, r: BudgetRequest, _| {
        let budgets = asked.clone();
        async move {
            budgets.ask(r).await;
            Ok(BudgetReply::Go)
        }
    });
    let node = listen(&run.join("node.sock"), 0o600)?;
    let placements = Arc::new(PlacementFile::new(Some(data.join("placements.cbor"))));
    let at =
        Places { name: here.name.clone(), run, data, etc, installation, mode, placements, budgets, archive };
    eprintln!(
        "core: listening in {}, the store is at revision {}",
        at.run.display(),
        store.snapshot().revision()
    );

    let (crown, seen) = watch::channel(None);
    let all = Doors { store: store.clone(), crown: seen, at: at.clone(), here: here.clone() };
    tokio::spawn(give_memory_back(store.clone()));
    tokio::spawn(archive::keep_writing(Arc::new(store.clone()), at.archive.clone()));
    tokio::spawn(leader::keep_placements(store.clone(), at.clone()));
    tokio::spawn(openbao::keep_telling(store.clone(), at.run.join("courier.sock")));
    let end = tokio::select! {
        why = leader::reign(&store, &at, crown) => Err(why),
        why = all.clone().sockets(client, node) => Err(why),
        why = all.network() => Err(why),
        r = budget => Err(format!("nobody answers on budget.sock any more: {r:?}")),
        why = here.join(&store) => Err(why),
        () = stop_signal() => {
            eprintln!("core: stopping");
            Ok(())
        }
    };
    // Others take over at once and need not find out first that this one is gone.
    let since = std::time::Instant::now();
    let r = tokio::time::timeout(Duration::from_secs(5), store.hand_over()).await;
    eprintln!("core: handed over after {:?}: {r:?}", since.elapsed());
    ENDING.store(true, SeqCst);
    store.close().await;
    end
}
/// What still runs finds the store closed, and that is no mistake.
static ENDING: AtomicBool = AtomicBool::new(false);

/// Planning thousands of objects needs much memory for a moment, and glibc keeps what was freed.
/// Only looks at the store, so a quiet hour still writes nothing.
async fn give_memory_back(store: DiskStore) {
    let mut last = 0;
    loop {
        tokio::time::sleep(std::time::Duration::from_secs(10)).await;
        let now = store.snapshot().revision();
        if now != last {
            last = now;
            #[cfg(all(target_os = "linux", target_env = "gnu"))]
            // SAFETY: takes no pointers, and may be called from any thread at any time.
            let _ = tokio::task::spawn_blocking(|| unsafe { libc::malloc_trim(0) }).await;
        }
    }
}
async fn stop_signal() {
    use tokio::signal::unix::{SignalKind, signal};
    let Ok(mut term) = signal(SignalKind::terminate()) else { return std::future::pending().await };
    tokio::select! {
        _ = term.recv() => {}
        _ = tokio::signal::ctrl_c() => {}
    }
}

fn main() -> ExitCode {
    // A mistake in one part must not leave the rest running with half of its knowledge. systemd
    // starts it again, and the start needs nothing but the store.
    let print = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |p| {
        if ENDING.load(SeqCst) {
            return;
        }
        print(p);
        if kermanich_store::catches() {
            return;
        }
        std::process::exit(101);
    }));
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("threads");
    let result = rt.block_on(run());
    // Calls that still run outside are found again by their intents.
    rt.shutdown_timeout(std::time::Duration::from_secs(1));
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            eprintln!("core: {why}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_the_web_console_gives_another_name() {
        let ask = |person: &str| Request::As { person: person.into(), request: Box::new(Request::Status) };
        let (who, q) = on_behalf("kermanich-ui".into(), ask("alice")).unwrap();
        assert!(who == "alice (ui)" && matches!(q, Request::Status));
        assert_eq!(on_behalf("bob".into(), Request::Status).unwrap().0, "bob");
        assert!(on_behalf("bob".into(), ask("alice")).is_err());
        assert!(on_behalf("root".into(), ask("alice")).is_err());
        assert!(on_behalf("kermanich-ui".into(), ask("a\nroot")).is_err());
        let twice = Request::As { person: "alice".into(), request: Box::new(ask("bob")) };
        assert!(on_behalf("kermanich-ui".into(), twice).is_err());
    }
}
