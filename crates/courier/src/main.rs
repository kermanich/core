//! `kermanich-courier`: the service around the library. No options; paths come from the environment.
use kermanich_courier::{Caller, Courier, audit::Audit, bao::Bao, login::LoginKey, login::Session};
use kermanich_proto::{mode::Says, secrets::Request, wire};
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::{env, fs, process::ExitCode, sync::Arc};
use tokio::{net::UnixListener, sync::mpsc};

/// Requests hold keys, names and the values that a person typed.
const QUESTION: usize = 8 << 20;

fn path(variable: &str, default: &str) -> PathBuf {
    env::var_os(variable).map_or_else(|| default.into(), PathBuf::from)
}
fn user_id(name: &str) -> Option<u32> {
    passwd(|n, id| (n == name).then_some(id))
}
/// Users of this system are local, so the file is enough. It is read for every call: a new engine
/// may have been installed meanwhile.
fn passwd<T>(mut f: impl FnMut(&str, u32) -> Option<T>) -> Option<T> {
    let text = fs::read_to_string("/etc/passwd").ok()?;
    text.lines().find_map(|l| {
        let mut w = l.split(':');
        f(w.next()?, w.nth(1)?.parse().ok()?)
    })
}
/// Users of the engines that work with values. The web console is none, although it has a user as well.
const ENGINES: [&str; 1] = ["kermanich-postgres"];

fn caller(uid: u32) -> Caller {
    if uid == 0 {
        return Caller::Root;
    }
    let name = passwd(|n, id| (id == uid).then(|| n.to_owned()));
    match name.as_deref() {
        Some("kermanich") => Caller::Core,
        Some("kermanich-broker") => Caller::Broker,
        Some(n) if ENGINES.contains(&n) => Caller::Engine,
        Some(_) | None => Caller::Nobody,
    }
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

async fn run() -> Result<(), String> {
    let run = path("KERMANICH_RUN", "/run/kermanich");
    let core = path("KERMANICH_DATA", "/var/lib/kermanich");
    let own = path("KERMANICH_COURIER_DATA", "/var/lib/kermanich-courier");
    let etc = path("KERMANICH_ETC", "/etc/kermanich");
    let at = |p: &Path| {
        let p = p.display().to_string();
        move |e: std::io::Error| format!("cannot use {p}: {e}")
    };
    let nodes = own.join("nodes");
    fs::create_dir_all(&nodes).map_err(at(&nodes))?;
    let key = LoginKey::load(&own.join("login.key")).map_err(at(&own.join("login.key")))?;
    let audit = own.join("audit.log");
    let (installation, file) = installation(&etc)?;
    let c = Arc::new(Courier {
        token_keys: Default::default(),
        installation,
        file,
        bao: Bao::new(path("KERMANICH_BAO", "/run/openbao/bao.sock")),
        session: Session::new(key),
        audit: Audit::open(&audit, 64 << 20).map_err(at(&audit))?,
        placements: core.join("placements.cbor"),
        nodes,
        login: path("KERMANICH_BACKUP_LOGIN", "/run/kermanich-backup/login"),
        old_login: path("KERMANICH_BACKUP_OLD_LOGIN", "/run/kermanich-backup/old-login"),
        said: Default::default(),
    });
    if user_id("kermanich").is_none() {
        eprintln!("courier: there is no user `kermanich`, so the core cannot ask anything");
    }
    let socket = run.join("courier.sock");
    if fs::symlink_metadata(&socket).is_ok_and(|m| m.file_type().is_socket()) {
        fs::remove_file(&socket).map_err(at(&socket))?;
    }
    let l = UnixListener::bind(&socket).map_err(at(&socket))?;
    // Everybody may connect. The kernel says who it is, and that decides.
    fs::set_permissions(&socket, fs::Permissions::from_mode(0o666)).map_err(at(&socket))?;
    eprintln!("courier: listening on {}", socket.display());
    let answer = move |who: tokio::net::unix::UCred, q: Request, _, _: mpsc::Receiver<()>| {
        let c = c.clone();
        async move { c.answer(caller(who.uid()), who.uid(), q).await }
    };
    // Its memory is small, and everybody may connect.
    let may = |uid| !matches!(caller(uid), Caller::Nobody);
    wire::serve_some(l, may, QUESTION, answer).await.map_err(|e| e.to_string())
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("courier: {e}");
            ExitCode::FAILURE
        }
    }
}
