//! Repositories to begin with, for `kermanich init`. Tests put each one through `check` and a real plan.
use kermanich_file::{Files, valid_name};
use kermanich_model::Id;

/// `kermanich-hello`, made from the same sources as this program and by the same build (`core/release/compile.sh`). It
/// comes with every release, so a machine needs no registry for it.
/// `None`: somebody built this program by hand.
pub const HELLO: Option<&str> = option_env!("KERMANICH_HELLO");
/// Its name in the registry, without the digest.
pub const NAME: &str = "ghcr.io/kermanich/hello";
/// Keeps the place of an image that nobody has named yet. `kermanich check` refuses it.
pub const NO_IMAGE: &str =
    "ghcr.io/kermanich/hello@sha256:0000000000000000000000000000000000000000000000000000000000000000";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Starter {
    Service,
    Database,
    Aws,
}
impl Starter {
    pub const ALL: [(&'static str, Starter, &'static str); 3] = [
        ("service", Starter::Service, "one service"),
        ("database", Starter::Database, "a service with a Postgres database"),
        ("aws", Starter::Aws, "a service, and a bucket in an account of AWS"),
    ];
}
#[derive(Clone, Debug)]
pub struct Wish {
    pub starter: Starter,
    pub installation: String,
    /// Name of the service, and of the namespace.
    pub name: String,
    pub host: Option<String>,
    /// What the service runs. `None`: nobody knows one yet.
    pub image: Option<String>,
    /// Number and region. Only for `aws`.
    pub account: Option<(String, String)>,
}

/// Files by their name in the repository. An error says what is wrong with an answer.
pub fn files(w: &Wish, id: &Id) -> Result<Files, String> {
    let Wish { installation, name, .. } = w;
    for (what, n) in [("the installation", installation), ("the service", name)] {
        if !valid_name(n) {
            return Err(format!("`{n}` is no name for {what}: use small letters, digits and dashes"));
        }
    }
    let mut target = format!(
        "# Everything in this folder belongs to one installation.\ntarget: {id}\ninstallation: {installation}\nnamespace: /{name}\n"
    );
    let folder = format!("targets/{installation}");
    let image = w.image.as_deref();
    let mut out = Files::new();
    let mut put = |file: &str, text: String| drop(out.insert(format!("{folder}/{file}"), text.into_bytes()));

    put(
        &format!("{name}.yaml"),
        if w.starter == Starter::Database { api(name, image) } else { service(name, image) },
    );
    if w.starter == Starter::Database {
        put("database.yaml", database(name));
    }
    if w.starter == Starter::Aws {
        let (account, region) =
            w.account.as_ref().ok_or("the number of the account and its region are missing")?;
        target += &format!(
            "aws:\n  account: \"{account}\"\n  region: {region}\n  # Nothing is made or changed in the account before this is true.\n  manage: false\n"
        );
        put("files.yaml", bucket(name));
    }
    if let Some(h) = &w.host {
        put("route.yaml", route(name, h));
    }
    put("target.yaml", target);
    Ok(out)
}
fn service(name: &str, image: Option<&str>) -> String {
    program(name, "Answers every request with what it was asked.", "", image)
}
fn api(name: &str, image: Option<&str>) -> String {
    let uses = format!(
        "  uses:
    # Gives DATABASE_URI, DATABASE_PASSWORD and more.
    - {{ref: Postgres/{name}, as: DATABASE, access: owner}}
"
    );
    program(name, "Answers every request, and counts them in the database.", &uses, image)
}
fn program(name: &str, about: &str, uses: &str, image: Option<&str>) -> String {
    let (says, image) = match image {
        Some(i) if i.starts_with(NAME) => {
            ("A small program that comes with kermanich. It listens on port 8080.", i)
        }
        Some(i) => ("It has to listen on port 8080, and to answer /health.", i),
        None => ("The zeros keep the place for an image. Nothing runs before you name one.", NO_IMAGE),
    };
    format!(
        "# {about} Put your own image here, with its digest.
kind: Service
name: {name}
spec:
  copies: 2
  ports:
    - {{port: 80, to: http, protocol: http}}
  pod:
    containers:
      main:
        # {says}
        image: {image}
        user: 10001
        ports: {{http: 8080}}
        resources: {{cpu: 50m, memory: 64Mi}}
        checks:
          ready: {{http: /health}}
{uses}"
    )
}
fn database(name: &str) -> String {
    format!(
        "kind: Postgres
name: {name}
spec:
  version: \"18\"
  access:
    # Without a role a program may read and write. This one makes its own table.
    - {{to: Service/{name}, role: owner}}
"
    )
}
fn bucket(name: &str) -> String {
    format!(
        "# A bucket on S3. It is never public, and old versions stay for 30 days.
# Once it exists, `uses: [{{ref: Bucket/{name}-files, as: FILES}}]` gives its name to a service.
kind: Bucket
name: {name}-files
spec:
  class: aws
  versions: {{keep: 30d}}
"
    )
}
fn route(name: &str, host: &str) -> String {
    format!(
        "# The name has to lead to a machine of the installation.\nkind: Route\nname: {name}\nspec:\n  hosts: [{host}]\n  to: Service/{name}\n"
    )
}
