//! `kermanich-core`: the store, the plans and the controllers behind two sockets. No options;
//! paths come from the environment.
use kermanich_control::{
    api::Api,
    builtin::{self, Context},
    courier::{PlacementFile, Socket},
    db::{Db, WriteError},
    driver::Driver,
    engines::Engines,
    link::{Links, Nodes},
    plan::Planner,
    sync::Syncer,
    world::World,
};
use kermanich_gitsync::GitSources;
use kermanich_proto::{
    Fault,
    client::{Input, Reply, Request},
    wire::{self, Link},
};
use kermanich_store::DiskStore;
use std::{
    env, fs, io,
    os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    process::ExitCode,
    sync::Arc,
};
use tokio::{net::UnixListener, sync::mpsc};

fn path(variable: &str, default: &str) -> PathBuf {
    env::var_os(variable).map_or_else(|| default.into(), PathBuf::from)
}
fn installation(etc: &Path) -> Result<String, String> {
    let p = etc.join("installation.yaml");
    let name = p.display().to_string();
    let text = fs::read(&p).map_err(|e| format!("cannot read {name}: {e}"))?;
    let docs = kermanich_file::parse(&name, &text).map_err(|e| e.to_string())?;
    let found = docs.first().and_then(|d| d.value.get("installation")?.as_text().map(str::to_owned));
    found.filter(|s| !s.is_empty()).ok_or(format!("{name} has no `installation`"))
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
    if caller != "kermanich-ui" || !plain || matches!(*request, Request::As { .. }) {
        return Err(Fault::new("NotAllowed", "only the web console asks for somebody else"));
    }
    Ok((format!("{person} (ui)"), *request))
}

async fn run() -> Result<(), String> {
    let run = path("KERMANICH_RUN", "/run/kermanich");
    let data = path("KERMANICH_DATA", "/var/lib/kermanich");
    let etc = path("KERMANICH_ETC", "/etc/kermanich");
    let installation = installation(&etc)?;

    let store = DiskStore::open(&data, Default::default()).map_err(|e| e.to_string())?;
    let world = World::real();
    let db = Db::new(Arc::new(store), world.clone());
    let (nodes, wakes) = Nodes::new();
    let c = Context {
        db: db.clone(),
        installation: installation.clone(),
        nodes: nodes.clone(),
        courier: Arc::new(Socket(run.join("courier.sock"))),
        up_since: world.now(),
    };
    let mut engines = Engines::default();
    builtin::install(&mut engines, &c);
    engines.remote(&run.join("engines"));
    let engines = Arc::new(engines);
    let placements = Arc::new(PlacementFile::new(Some(data.join("placements.cbor"))));
    placements.update(&db.view()).map_err(|e| format!("cannot write the placement table: {e}"))?;
    let planner = Arc::new(Planner::new(db.clone(), engines.clone(), &installation));
    let sources = GitSources::new(etc.join("sources.yaml"), data.join("git"));
    let syncer = Arc::new(Syncer::new(db.clone(), planner.clone(), Arc::new(sources)));
    let api = Arc::new(Api { c, planner, syncer: syncer.clone() });
    let driver = Arc::new(Driver::new(db.clone(), engines, &installation, placements.clone()));
    let links = Links { db: db.clone(), nodes, placements, installation };

    let client = listen(&run.join("client.sock"), 0o660)?;
    let node = listen(&run.join("node.sock"), 0o600)?;
    let own = fs::metadata(run.join("node.sock")).map_err(|e| e.to_string())?.uid();
    eprintln!("core: listening in {}, the store is at revision {}", run.display(), db.view().revision());

    tokio::spawn(give_memory_back(db.clone()));
    tokio::spawn(async move { syncer.run().await });
    tokio::spawn(async move {
        loop {
            let Ok((s, _)) = node.accept().await else {
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                continue;
            };
            // The mode of the socket keeps others out already. This also holds if somebody changes it.
            if !s.peer_cred().is_ok_and(|p| p.uid() == 0 || p.uid() == own) {
                continue;
            }
            let links = links.clone();
            tokio::spawn(async move {
                eprintln!("core: a node connected");
                let why = links.serve(Link::new(s)).await;
                eprintln!("core: the connection to a node ended: {why}");
            });
        }
    });
    let answer = move |who: tokio::net::unix::UCred,
                       q: Request,
                       early: wire::Early<Reply>,
                       more: mpsc::Receiver<Input>| {
        let api = api.clone();
        async move {
            let (tx, mut rx) = mpsc::channel(16);
            let (name, q) = on_behalf(name_of(who.uid()), q)?;
            let work = api.talk(&name, q, &tx, more);
            tokio::pin!(work);
            let last = loop {
                tokio::select! {
                    biased;
                    Some(r) = rx.recv() => if !early.send(r).await { break None },
                    r = &mut work => break Some(r),
                }
            };
            while let Ok(r) = rx.try_recv() {
                early.send(r).await;
            }
            last.unwrap_or_else(|| Err(Fault::new("Interrupted", "nobody listens any more")))
        }
    };
    tokio::select! {
        why = driver.run(wakes) => Err(WriteError::Stopped(why).to_string()),
        r = wire::serve_talk(client, answer) => Err(r.err().map_or_else(|| "the socket closed".into(), |e| e.to_string())),
        () = stop_signal() => {
            eprintln!("core: stopping");
            Ok(())
        }
    }
}
/// Planning thousands of objects needs much memory for a moment, and glibc keeps what was freed.
/// Only looks at the store, so a quiet hour still writes nothing.
async fn give_memory_back(db: Db) {
    let mut last = 0;
    loop {
        tokio::time::sleep(std::time::Duration::from_secs(10)).await;
        let now = db.view().revision();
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
        print(p);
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
