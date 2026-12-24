//! `kermanich`, also `kerm`: the command line. Data goes to standard output, errors to standard error.
mod accounts;
mod alone;
mod approve;
mod authority;
mod backup;
mod book;
mod check;
mod ci;
mod cloud;
mod cluster;
mod complete;
mod connect;
mod cost;
mod dead;
mod dev;
mod doctor;
mod env;
mod files;
mod health;
mod init;
mod keeper;
mod leave;
mod local;
mod logs;
mod man;
mod newcomer;
mod operate;
mod patch;
mod place;
mod plan;
#[cfg(test)]
mod reference;
mod release;
mod remote;
mod retire;
mod schema;
mod setup;
mod show;
mod signin;
mod status;
mod store;
mod terminal;
mod terraform;
mod uninstall;
mod updates;
mod upgrade;

use clap::{Args, FromArgMatches, Parser, Subcommand};
use kermanich_model::{Id, Value};
use kermanich_proto::client::{Listed, Plan, Reply, Request};
use kermanich_proto::node::SessionEvent;
use kermanich_proto::secrets::Hidden;
use kermanich_proto::{Fault, web, wire};
use show::{Paint, clean};
use std::io::{self, IsTerminal, Read, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

#[derive(Parser)]
#[command(
    name = "kermanich",
    version = kermanich_proto::version::shown(),
    about = "Describes what should run, and keeps it running",
    max_term_width = 110
)]
struct Cli {
    /// Print data instead of text.
    #[arg(long, global = true)]
    json: bool,
    /// Only the installation in the VM of `kermanich dev`.
    #[arg(long, global = true, env = "KERMANICH_DEV", value_parser = clap::builder::FalseyValueParser::new())]
    dev: bool,
    #[command(subcommand)]
    what: What,
}
#[derive(Args)]
struct Named {
    /// Such as Service/shop.
    object: String,
    /// Namespace, such as /shop. Not needed when the name is unique.
    #[arg(short, long, env = "KERMANICH_NAMESPACE")]
    namespace: Option<String>,
}

#[derive(Subcommand)]
enum What {
    /// Install everything on this empty Debian 13 machine.
    ///
    /// It can be repeated. What is there and right already stays as it is.
    Setup(setup::Setup),
    /// Backups of the installation, encrypted, outside of its machines.
    ///
    /// They hold everything that it needs to rise again on empty machines.
    #[command(subcommand)]
    Backup(backup::BackupCommand),
    /// A machine outside of the installation that keeps its backups.
    #[command(subcommand)]
    BackupServer(keeper::KeeperCommand),
    /// Releases of kermanich: list them, get one, check one.
    ///
    /// One that was fetched here installs machines that have no internet.
    #[command(subcommand)]
    Release(release::ReleaseCommand),
    /// Go to a new release, one machine after the other.
    ///
    /// Replaces the programs of all machines. Until `finish` there is a way back.
    Upgrade(upgrade::Upgrade),
    /// Take kermanich off this machine.
    ///
    /// Says first what goes and what stays, and refuses while the installation still counts on the machine or
    /// volumes lie on it.
    Uninstall(uninstall::Uninstall),
    #[command(subcommand, hide = true)]
    Machine(upgrade::MachineCommand),
    /// What is applied, what waits and what is broken.
    Status {
        /// `aws`: calls, waiting times and changes made outside, by account.
        cloud: Option<String>,
    },
    /// Check this machine: services, disks, OpenBao.
    Doctor {
        /// `aws`: check the roles instead, and say which rights they lack.
        cloud: Option<String>,
        /// Only this account, also when no target names it yet.
        #[arg(long, requires_all = ["cloud", "region"])]
        account: Option<String>,
        #[arg(long, requires = "account")]
        region: Option<String>,
    },
    /// Connect accounts of a cloud, and take that back.
    #[command(subcommand)]
    Cloud(accounts::CloudCommand),
    /// Write what exists in an account to files. Reads only.
    Import {
        /// `aws`
        cloud: String,
        #[arg(long)]
        account: String,
        #[arg(long)]
        region: String,
        /// New folder, such as targets/aws-test.
        #[arg(long)]
        to: PathBuf,
        /// Only this kind, such as AWS::S3::Bucket. Can be repeated.
        #[arg(long = "kind")]
        kinds: Vec<String>,
        /// Only what Terraform has made: a file with the output of `terraform show -json`, or `-` for the input. Also
        /// writes a script that takes these things out of the state of Terraform, and the way back.
        #[arg(long, conflicts_with = "kinds")]
        terraform: Option<PathBuf>,
    },
    /// Write files to begin with: a service, a database, or AWS.
    ///
    /// Asks what it needs to know, unless the options say it. Writes over nothing.
    Init(init::Init),
    /// Write JSON Schemas, so that an editor completes and checks files.
    Schema(schema::Schema),
    /// Say what is wrong with files, and what was probably meant.
    ///
    /// Needs no installation, and says what only one could check. Exit code: 0 no mistakes, 1 mistakes.
    Check(check::Check),
    /// Show what local files would change. Changes nothing.
    ///
    /// Exit code: 0 nothing, 2 changes, 3 a person is needed, 1 an error.
    Plan(plan::Plan),
    /// Apply local files, without Git.
    ///
    /// Exit code: 0 applied, 3 a person is needed for a part of it, 1 an error.
    Apply {
        folder: PathBuf,
        /// Hash of the plan that was looked at. Anything worse than it stops.
        #[arg(long)]
        expect: Option<String>,
    },
    /// Change what runs for a while, in an installation for tests.
    ///
    /// Nothing of it goes to Git, and new commits of the target wait until the last patch has ended. Exit code: as for
    /// `plan` and `apply`.
    Patch(patch::Patch),
    /// Hold what the disks of a namespace have at one moment, for tests.
    #[command(subcommand)]
    Env(env::EnvCommand),
    /// Fetch the repositories now, instead of within 30 seconds.
    Sync { target: Option<String> },
    /// List objects, or show one.
    Get {
        /// A kind such as Service, or Service/shop. Nothing lists everything.
        what: Option<String>,
        #[arg(short, long, env = "KERMANICH_NAMESPACE")]
        namespace: Option<String>,
        #[arg(short, long, value_parser = ["yaml", "json"])]
        output: Option<String>,
    },
    /// Describe a kind or one of its fields, such as Service.rollout.
    ///
    /// Without a name: all kinds. Needs no installation.
    Explain { path: Option<String> },
    /// Why an object is not ready, and what to do.
    Why {
        #[command(flatten)]
        object: Named,
        /// Instead: whether it may connect to this one, such as Service/shop.
        #[arg(long)]
        to: Option<String>,
    },
    /// Who changed an object, and when.
    History {
        #[command(flatten)]
        object: Named,
        #[arg(long, default_value_t = 50)]
        limit: u32,
    },
    /// Output of a program.
    Logs {
        #[command(flatten)]
        object: Named,
        #[arg(short, long)]
        container: Option<String>,
        #[arg(long, default_value_t = 100)]
        tail: u32,
        #[arg(short, long)]
        follow: bool,
        /// ID of one copy, from `kermanich get`.
        #[arg(long)]
        copy: Option<String>,
        /// Only one copy: the one that has a problem, or the newest.
        #[arg(long, conflicts_with = "copy")]
        one: bool,
        /// With the time of each line. Not together with --copy or --one.
        #[arg(long, conflicts_with_all = ["copy", "one"])]
        times: bool,
    },
    /// Open a port here that leads to a service or a database.
    ///
    /// Every connection goes over the core to a copy that works, so nothing is opened to the network. It needs the
    /// role `operator`, and the history of the object says who did it. A program still asks for its password.
    Connect(connect::Connect),
    /// Run a command in a copy of a program.
    Exec {
        #[command(flatten)]
        object: Named,
        #[arg(short, long)]
        container: Option<String>,
        #[arg(long)]
        copy: Option<String>,
        /// Run it on a terminal, as in `exec -it Service/shop -- sh`.
        #[arg(short, long)]
        terminal: bool,
        /// Send standard input to the command.
        #[arg(short, long)]
        input: bool,
        #[arg(last = true, required = true)]
        command: Vec<String>,
    },
    /// Start a job.
    Run {
        #[command(flatten)]
        object: Named,
        #[arg(long = "set", value_name = "KEY=VALUE")]
        set: Vec<String>,
    },
    /// Values that a person supplies.
    #[command(subcommand)]
    Secret(SecretCommand),
    /// Sign that something may be lost, after showing what.
    Approve(approve::Approve),
    /// Sign on the machine with the key, without an installation.
    ///
    /// Prints the signature. `kermanich approve` takes it on the other machine.
    Sign(approve::Sign),
    /// People who may approve losses.
    #[command(subcommand)]
    Approver(approve::ApproverCommand),
    /// What was asked for, what waits and what is held.
    Operations {
        id: Option<String>,
        /// Also those that are over.
        #[arg(long)]
        all: bool,
    },
    /// End a claim, or an operation that has not begun.
    Cancel { id: String },
    /// Hold something for a while: pause, freeze, hold or scale.
    Claim(operate::Claim),
    /// Decide about the rollout of a Service.
    #[command(subcommand)]
    Rollout(operate::RolloutCommand),
    /// Start runs of a Workflow or a Promotion, and list them.
    #[command(subcommand)]
    Workflow(operate::WorkflowCommand),
    /// Answer a question of the installation.
    ///
    /// Without a choice it shows the question.
    Answer { question: String, choice: Option<String> },
    /// Bring back an object that was deleted and can still be undone.
    Undelete(Named),
    /// Start an operation of an object, such as `rotate` of a database.
    ///
    /// `kermanich explain Postgres` says which operations a kind has.
    Operate {
        #[command(flatten)]
        object: Named,
        operation: String,
    },
    /// Repositories that this installation trusts.
    #[command(subcommand)]
    Source(SourceCommand),
    /// Machines that run copies.
    #[command(subcommand)]
    Node(cluster::NodeCommand),
    /// Storage for volumes that somebody else runs, such as Ceph.
    #[command(subcommand)]
    Storage(cluster::StorageCommand),
    /// Machines that keep the store.
    #[command(subcommand)]
    Member(cluster::MemberCommand),
    /// Who may do what.
    #[command(subcommand)]
    Role(cluster::RoleCommand),
    /// Which namespaces may use which names and accounts of clouds.
    ///
    /// Until there is a role or a share, everybody may use all of them.
    #[command(subcommand)]
    Share(cluster::ShareCommand),
    /// How much a namespace may take, with everything below it.
    #[command(subcommand)]
    Limit(cluster::LimitCommand),
    /// Security updates of the machines, one after the other.
    ///
    /// Without a word after it: what is due, and what is in the way.
    Updates {
        #[command(subcommand)]
        what: Option<updates::UpdatesCommand>,
    },
    /// What needs a person now, who is told, and whether that works.
    Alert {
        #[command(subcommand)]
        what: Option<cluster::AlertCommand>,
    },
    /// The key that signs what programs show to outsiders.
    ///
    /// Programs prove with a token who they are, for example to AWS. This is about its issuer and its keys.
    Identity {
        #[command(subcommand)]
        what: Option<cluster::IdentityCommand>,
    },
    /// Who signs the certificates that no public authority signs.
    ///
    /// It also prints the root that browsers need.
    Authority {
        #[command(subcommand)]
        what: Option<authority::AuthorityCommand>,
    },
    /// Use kermanich from another machine, with a key.
    ///
    /// Nobody needs a login on the machines of the installation.
    #[command(subcommand)]
    Key(remote::KeyCommand),
    /// Jobs of GitHub Actions or GitLab CI that may plan here.
    ///
    /// They keep no key there, and can never apply anything.
    #[command(subcommand)]
    Ci(ci::CiCommand),
    /// Sign in from this computer, with a code at the console.
    ///
    /// It uses the sign-in provider of the installation.
    Signin(signin::SignIn),
    /// People who come from the sign-in provider, and who it is.
    #[command(subcommand)]
    Person(signin::PersonCommand),
    /// Repair the store on this machine, while its core does not run.
    #[command(subcommand)]
    Store(store::StoreCommand),
    /// Open the web console: prints a link that works once.
    Ui {
        /// End your sessions instead. As root: those of everybody.
        #[arg(long)]
        end: bool,
    },
    /// Write files in their canonical form.
    Fmt {
        folder: PathBuf,
        /// Change nothing, and fail if a file differs.
        #[arg(long)]
        check: bool,
    },
    /// Print a new permanent ID.
    Id,
    /// An installation of your own, in a small VM on this computer.
    ///
    /// The same files work as in production. Only the class of some objects differs, such as `class: dev` for a
    /// database. For Linux with KVM, or macOS 13 or later (tried on one Mac with an Apple processor).
    #[command(subcommand)]
    Dev(dev::Dev),
    /// Print what completes commands in bash, zsh, fish or PowerShell.
    ///
    /// It completes commands, options, kinds and fields, and names of objects from the installation. The scripts
    /// for bash, zsh and fish are tested. The one for PowerShell may not have run yet.
    Completion(complete::Completion),
    /// Write the man pages into a folder.
    Man(man::Man),
    /// Holds the VM of `kermanich dev`.
    #[command(name = "__machine", hide = true)]
    Machine_ {
        /// Only ask macOS whether it would take the VM.
        #[arg(long)]
        check: bool,
    },
    /// The part of `kermanich dev` in the VM.
    #[command(name = "__inside", hide = true, subcommand)]
    Inside(dev::inside::Inside),
    #[command(name = "__complete", hide = true, disable_help_flag = true)]
    Complete(complete::Typed),
    #[command(hide = true)]
    RotateAudit {
        #[arg(long)]
        force: bool,
    },
}
#[derive(Subcommand)]
enum SecretCommand {
    /// Store a new version. Values are typed at a hidden prompt, or one comes from standard input, or each from a file.
    Set {
        #[command(flatten)]
        object: Named,
        #[arg(long = "key", required_unless_present_any = ["files", "map"])]
        keys: Vec<String>,
        /// The value of a key is this file, such as tls.crt=shop.crt. More than one is possible.
        #[arg(long = "file", value_name = "KEY=PATH")]
        files: Vec<String>,
        /// Standard input is one JSON object with a text for each key, as `backup-server login` writes it.
        #[arg(long, conflicts_with_all = ["keys", "files", "exact"])]
        map: bool,
        /// Keep a line break at the end of the input.
        #[arg(long)]
        exact: bool,
    },
}
/// Trusted repositories.
#[derive(Subcommand)]
enum SourceCommand {
    /// Accept a history that was rewritten.
    Accept {
        commit: String,
        /// Folder of the target, such as targets/dev.
        #[arg(long)]
        target: String,
    },
}

/// Everything to print, and the exit code. It is written at once, so a reader such as `grep -q` that
/// leaves early cannot change the code.
type Out = Result<(String, u8), Fault>;

fn main() -> ExitCode {
    let parsed = book::command().try_get_matches().and_then(|m| Cli::from_arg_matches(&m));
    let cli = match parsed {
        Ok(c) => c,
        Err(e) => {
            let _ = e.print();
            // 2 means "changes" for `plan`, so a wrong command must not use it.
            return if e.use_stderr() { ExitCode::FAILURE } else { ExitCode::SUCCESS };
        }
    };
    let plain =
        std::env::var_os("NO_COLOR").is_some() || std::env::var_os("TERM").is_some_and(|t| t == "dumb");
    let paint = Paint(io::stdout().is_terminal() && !plain);
    let rt = match tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build() {
        Ok(rt) => rt,
        Err(e) => return fail(&Fault::new("Internal", e.to_string()), cli.json),
    };
    let work = async {
        remote::connect(&cli.what, cli.dev).await?;
        place::say(&cli.what, cli.json).await;
        run(cli.what, cli.json, &paint).await
    };
    let end = rt.block_on(work);
    remote::clean_up();
    match end {
        Ok((text, code)) => {
            let _ = io::stdout().write_all(text.as_bytes()).and_then(|()| io::stdout().flush());
            ExitCode::from(code)
        }
        Err(f) => fail(&f, cli.json),
    }
}
fn fail(f: &Fault, json: bool) -> ExitCode {
    if json {
        eprintln!("{}", serde_json::json!({"code": f.code, "text": f.text, "fix": f.fix}));
    } else {
        // Several mistakes come in several lines.
        for (n, l) in f.text.lines().enumerate() {
            eprintln!("{} {}", if n == 0 { "error:" } else { "      " }, clean(l));
        }
        for (n, l) in f.fix.lines().enumerate() {
            eprintln!("  {} {}", if n == 0 { "next:" } else { "     " }, clean(l));
        }
    }
    ExitCode::FAILURE
}
fn usage(text: impl Into<String>) -> Fault {
    Fault::new("Usage", text)
}

fn sockets() -> PathBuf {
    if let Some(p) = remote::SOCKETS.get() {
        return p.clone();
    }
    std::env::var_os("KERMANICH_RUN").map_or_else(|| "/run/kermanich".into(), PathBuf::from)
}
/// One question to the core. A core that is down is noticed at once, and one that hangs after `seconds`.
async fn ask(q: Request, seconds: f32) -> Result<Reply, Fault> {
    let path = sockets().join("client.sock");
    let late = Fault::new("Timeout", format!("the core did not answer within {seconds} s"));
    match tokio::time::timeout(Duration::from_secs_f32(seconds), wire::call(&path, &q)).await {
        Ok(r) => r.map_err(advice),
        Err(_) => Err(late.fix("journalctl -u kermanich-core -n 50")),
    }
}
fn advice(f: Fault) -> Fault {
    if f.code != "Unreachable" || !f.fix.is_empty() {
        return f;
    }
    let fix = match f.text.contains("ermission denied") {
        true => "use root, or a user of the group `kermanich`",
        false if remote::is_here() => "systemctl status kermanich-core",
        false => return remote::nowhere(),
    };
    f.fix(fix)
}
const SHORT: f32 = 20.0;

fn path(namespace: &str) -> String {
    format!("/{}", namespace.trim_matches('/'))
}
/// Accepts `service/shop` for `Service/shop`.
fn kind(k: &str) -> String {
    let known = kermanich_types::all().keys().find(|x| x.eq_ignore_ascii_case(k));
    known.cloned().unwrap_or_else(|| k.to_owned())
}
async fn list(kind: Option<String>, namespace: Option<String>) -> Result<(u64, Vec<Listed>), Fault> {
    match ask(Request::List { kind, namespace }, SHORT).await? {
        Reply::Objects { revision, objects } => Ok((revision, objects)),
        _ => Err(unexpected()),
    }
}
fn unexpected() -> Fault {
    Fault::new("Protocol", "the core gave an answer of another kind")
        .fix("use the same version of both programs")
}

impl Named {
    /// Namespace and label. Without a namespace the name must be unique.
    async fn find(&self) -> Result<(String, String), Fault> {
        let (k, name) =
            self.object.split_once('/').filter(|x| !x.0.is_empty() && !x.1.is_empty()).ok_or_else(|| {
                usage(format!("`{}`: write kind and name, such as Service/shop", self.object))
            })?;
        let k = kind(k);
        let label = format!("{k}/{name}");
        if let Some(n) = &self.namespace {
            return Ok((path(n), label));
        }
        let (_, all) = list(Some(k), None).await?;
        let mut places: Vec<String> =
            all.into_iter().filter(|l| l.object.name == name).map(|l| l.namespace).collect();
        match places.len() {
            0 => Err(Fault::new("NotFound", format!("there is no {label}"))),
            1 => Ok((places.remove(0), label)),
            _ => Err(usage(format!("{label} exists in {}", places.join(", "))).fix("add -n <namespace>")),
        }
    }
}

async fn run(what: What, json: bool, p: &Paint) -> Out {
    let text = |t: String| Ok((t, 0));
    let done = |r: Reply| match r {
        Reply::Done(t) | Reply::Text(t) if json => Ok((format!("{:#}\n", serde_json::json!({"text": t})), 0)),
        // A description may have several lines.
        Reply::Done(t) | Reply::Text(t) => Ok((t.lines().map(|l| clean(l) + "\n").collect(), 0)),
        _ => Err(unexpected()),
    };
    match what {
        What::Setup(s) => setup::run(s).await,
        What::Release(c) => release::run(c, json),
        What::Backup(c) => backup::run(c, json).await,
        What::BackupServer(c) => keeper::run(c, json).await,
        What::Upgrade(u) => upgrade::run(u).await,
        What::Machine(c) => upgrade::machine(c).await,
        What::RotateAudit { force } => {
            kermanich_setup::rotate_audit(force)?;
            text(String::new())
        }
        What::Doctor { cloud: Some(c), account, region } => {
            let place = account.zip(region).map(|(account, region)| kermanich_proto::cloud::Place {
                cloud: c.clone(),
                account,
                region,
            });
            cloud::doctor(&c, place, json).await
        }
        What::Cloud(c) => accounts::run(c).await,
        What::Status { cloud: Some(c) } => cloud::status(&c, json).await,
        What::Import { cloud, account, region, to, kinds, terraform } => {
            let place = kermanich_proto::cloud::Place { cloud, account, region };
            cloud::import(place, &to, kinds, terraform.as_deref(), json).await
        }
        What::Doctor { cloud: None, .. } => {
            let (t, bad) = doctor::run(&sockets(), p, json).await;
            Ok((t, bad as u8))
        }
        What::Completion(c) => text(complete::script(&c).into()),
        What::Man(m) => man::run(&m),
        What::Dev(d) => dev::run(d, json, p).await,
        What::Machine_ { check } => dev::machine::run(dev::folder()?, check).await,
        What::Inside(c) => dev::inside::run(c).await,
        What::Complete(t) => complete::run(t).await,
        What::Id => text(format!("{}\n", Id::fresh())),
        What::Fmt { folder, check } => {
            let l = local::fmt(&folder, check)?;
            Ok((l.iter().map(|f| format!("{f}\n")).collect(), (check && !l.is_empty()) as u8))
        }
        What::Status { cloud: None } => match ask(Request::Status, 1.8).await? {
            Reply::Status(v) if json => text(format!("{:#}\n", show::json_of(&v))),
            Reply::Status(v) => text(format!("Asked: {}\n{}", place::words(), status::print(&v, p))),
            _ => Err(unexpected()),
        },
        What::Check(c) => {
            types();
            check::run(c, json)
        }
        What::Init(i) => init::run(i),
        What::Schema(s) => {
            types();
            schema::run(s)
        }
        What::Uninstall(c) => uninstall::run(c, json).await,
        What::Plan(c) => plan::run(c, json, p).await,
        What::Ci(c) => ci::run(c, json).await,
        What::Apply { folder, expect } => {
            let (target, files) = local::target(&folder)?;
            let seen = |t: String| if json { t } else { local::seen(&folder, &t) };
            let r = ask(Request::Apply { files, target, expect }, 120.0).await;
            match r.map_err(|f| Fault { text: seen(f.text), ..f })? {
                Reply::Plan(x) => {
                    Ok((seen(plan(&x, true, json, p)), if x.waits_for.is_empty() { 0 } else { 3 }))
                }
                r => done(r),
            }
        }
        What::Patch(c) => patch::run(c, json, p).await,
        What::Env(c) => env::run(c, json, p).await,
        What::Sync { target } => done(ask(Request::Sync { target }, 180.0).await?),
        What::Get { what, namespace, output } => {
            let output = output.as_deref().or(json.then_some("json"));
            get(what, namespace, output, p).await
        }
        What::Explain { path } => explain(path, json, p).await,
        What::Why { object, to } => {
            let (namespace, label) = object.find().await?;
            let q = match to {
                Some(to) => Request::Reach { namespace, from: label.clone(), to },
                None => Request::Why { namespace, label: label.clone() },
            };
            match ask(q, SHORT).await? {
                Reply::Why(l) if json => text(format!("{:#}\n", serde_json::json!(l))),
                Reply::Why(l) if l.is_empty() => text(format!("{label} is as described\n")),
                Reply::Why(l) => {
                    let one = |w: &kermanich_proto::client::WhyLine| {
                        format!(
                            "{}\n  why:  {}\n  next: {}\n",
                            clean(&w.what),
                            clean(&w.cause),
                            clean(&w.next)
                        )
                    };
                    text(l.iter().map(one).collect())
                }
                _ => Err(unexpected()),
            }
        }
        What::History { object, limit } => {
            let (namespace, label) = object.find().await?;
            match ask(Request::History { namespace, label, limit }, SHORT).await? {
                Reply::History(l) if json => {
                    let one = |e: &kermanich_proto::client::AuditEntry| {
                        serde_json::json!({"number": e.number, "at": e.at, "who": e.who, "object": e.object,
                            "label": e.label, "what": e.what, "detail": show::json_of(&e.detail)})
                    };
                    text(format!("{:#}\n", l.iter().map(one).collect::<serde_json::Value>()))
                }
                Reply::History(l) => text(show::history(&l)),
                _ => Err(unexpected()),
            }
        }
        What::Connect(c) => connect::run(c).await,
        What::Logs { object, container, tail, follow, copy, one, times } => {
            let (namespace, label) = object.find().await?;
            // Each run of a job is a story of its own, so of those only one is shown.
            if copy.is_none() && !one && !label.starts_with("Job/") {
                let o = logs::Of { namespace, label, container, tail, follow, times };
                return logs::run(o).await;
            }
            session(Request::Logs { namespace, label, container, copy, tail, follow }).await
        }
        What::Exec { object, container, copy, terminal: true, input, command } => {
            let (namespace, label) = object.find().await?;
            if !input {
                return Err(usage("a terminal needs input").fix("write `exec -it`"));
            }
            let exec = |size| Request::Exec {
                namespace,
                label,
                container,
                command,
                input: vec![],
                copy,
                terminal: Some(size),
                more: true,
            };
            terminal::talk(&sockets().join("client.sock"), exec).await
        }
        What::Ui { end } => {
            let q = if end { web::Request::SignOut } else { web::Request::Login };
            let own = || std::env::var_os("KERMANICH_UI_RUN").map(PathBuf::from);
            let p =
                remote::vm().or_else(own).unwrap_or_else(|| "/run/kermanich-ui".into()).join("login.sock");
            match wire::call(&p, &q).await.map_err(|f| match f.code.as_str() {
                "Unreachable" if f.text.contains("ermission denied") => {
                    f.fix("use root, or a user of the group `kermanich`")
                }
                "Unreachable" => f.fix("systemctl status kermanich-ui"),
                _ => f,
            })? {
                web::Reply::Open { address, code, seconds } if json => {
                    let j = serde_json::json!({"address": address, "code": code, "seconds": seconds});
                    text(format!("{j:#}\n"))
                }
                web::Reply::Open { address, code, seconds } => text(format!(
                    "{address}/#login={code}\n\nOpen this in a browser within {} minutes. It works once.\n\
                     From another machine: ssh -L 7600:127.0.0.1:7600 <this machine>\n",
                    seconds / 60
                )),
                web::Reply::Done(t) => text(t + "\n"),
            }
        }
        What::Exec { object, container, copy, terminal: false, input, command } => {
            let (namespace, label) = object.find().await?;
            let mut bytes = vec![];
            if input {
                io::stdin().read_to_end(&mut bytes).map_err(|e| usage(format!("standard input: {e}")))?;
            }
            let (terminal, more) = (None, false);
            session(Request::Exec {
                namespace,
                label,
                container,
                command,
                input: bytes,
                copy,
                terminal,
                more,
            })
            .await
        }
        What::Run { object, set } => {
            let (namespace, label) = object.find().await?;
            let Some(job) = label.strip_prefix("Job/").map(str::to_owned) else {
                return Err(usage(format!("{label} is no Job")));
            };
            let pair = |s: &String| {
                let (k, v) = s.split_once('=').ok_or_else(|| usage(format!("--set {s}: write key=value")))?;
                Ok((k.to_owned(), v.to_owned()))
            };
            let parameters = set.iter().map(pair).collect::<Result<_, Fault>>()?;
            done(ask(Request::Run { namespace, job, parameters }, SHORT).await?)
        }
        What::Secret(SecretCommand::Set { object, keys, files, map, exact }) => {
            let (namespace, label) = object.find().await?;
            let Some(name) = label.strip_prefix("Secret/").map(str::to_owned) else {
                return Err(usage(format!("{label} is no Secret")));
            };
            let mut of_files = files.iter().map(|f| from_file(f)).collect::<Result<Vec<_>, _>>()?;
            let mut keys = match () {
                () if map => read_map(io::stdin())?,
                () if keys.is_empty() => vec![],
                () => read_values(keys, exact)?,
            };
            keys.append(&mut of_files);
            done(ask(Request::SetSecret { namespace, name, keys }, 30.0).await?)
        }
        What::Approve(a) => approve::approve(a).await,
        What::Sign(s) => approve::sign(&s),
        What::Approver(c) => approve::approver(c, json).await,
        What::Operations { id, all } => operate::operations(id, all, json).await,
        What::Cancel { id } => operate::cancel(id).await,
        What::Claim(c) => operate::claim(c).await,
        What::Rollout(c) => operate::rollout(c).await,
        What::Workflow(c) => operate::workflow(c, json).await,
        What::Answer { question, choice: Some(choice) } => {
            done(ask(Request::Answer { question, choice }, SHORT).await?)
        }
        What::Answer { question: id, choice: None } => {
            match ask(Request::Operation { id: id.clone() }, SHORT).await? {
                Reply::Operation(o) if show::is_question(&o) => {
                    Ok((format!("{}: {}\n", clean(&o.object), clean(&o.state)), 3))
                }
                Reply::Operation(_) => {
                    Err(usage(format!("{id} needs a signature")).fix(format!("kermanich approve {id}")))
                }
                _ => Err(unexpected()),
            }
        }
        What::Undelete(o) => {
            let (namespace, label) = o.find().await?;
            done(ask(Request::Undelete { namespace, label }, SHORT).await?)
        }
        What::Operate { object, operation } => {
            let (namespace, label) = object.find().await?;
            done(ask(Request::Operate { namespace, label, operation }, SHORT).await?)
        }
        What::Node(c) => cluster::nodes(c, json).await,
        What::Storage(c) => cluster::storage(c, json).await,
        What::Member(c) => cluster::members(c, json).await,
        What::Role(c) => cluster::roles(c, json).await,
        What::Share(c) => cluster::shares(c, json).await,
        What::Limit(c) => cluster::limits(c, json).await,
        What::Authority { what } => authority::run(what, json).await,
        What::Alert { what } => cluster::alerts(what, json).await,
        What::Updates { what } => updates::run(what, json).await,
        What::Identity { what } => cluster::identity(what, json).await,
        What::Key(c) => remote::keys(c, json).await,
        What::Signin(c) => signin::sign_in(c, json).await,
        What::Person(c) => signin::people(c, json).await,
        What::Store(c) => store::run(c),
        What::Source(SourceCommand::Accept { commit, target }) => {
            done(ask(Request::AcceptHistory { target, commit }, 180.0).await?)
        }
    }
}

fn plan(x: &Plan, applied: bool, json: bool, p: &Paint) -> String {
    if json { format!("{:#}\n", show::json_plan(x)) } else { show::plan(x, applied, p) }
}

/// From this program itself. Only a kind that it does not know is asked for elsewhere.
async fn explain(path: Option<String>, json: bool, p: &Paint) -> Out {
    use kermanich_types::explain as about;
    types();
    let Some(path) = path else {
        let all = about::kinds();
        if json {
            let one = |(kind, publisher, about): &(String, String, String)| serde_json::json!({"kind": kind, "publisher": publisher, "about": about});
            return Ok((format!("{:#}\n", all.iter().map(one).collect::<serde_json::Value>()), 0));
        }
        let (ours, cloud): (Vec<_>, Vec<_>) = all.into_iter().partition(|k| !k.0.contains("::"));
        let wide = ours.iter().map(|k| k.0.len()).max().unwrap_or(0);
        let mut t: String =
            ours.iter().map(|k| format!("{}  {}\n", p.bold(&format!("{:wide$}", k.0)), k.2)).collect();
        if !cloud.is_empty() {
            t += &format!(
                "\n{} kinds of clouds, such as {}. All of them: kermanich explain --json\n",
                cloud.len(),
                cloud[0].0
            );
        }
        return Ok((
            t + "\nMore about one, with an example: kermanich explain Service\nAbout a field: kermanich explain Service.rollout\n",
            0,
        ));
    };
    let give = |t: String| match json {
        true => (format!("{:#}\n", serde_json::json!({"text": t})), 0),
        false => (t, 0),
    };
    match about::explain(&path) {
        // What the two do together stands in neither of them.
        Ok(t) if matches!(&*path, "Target" | "Package") => Ok(give(format!(
            "{}\nHow targets and packages work together: {}\n",
            t.trim_end(),
            kermanich_proto::version::docs("develop/packages")
        ))),
        Ok(t) => Ok(give(t)),
        // An installation may have an add-on or a cloud that this program does not know.
        Err(text) if about::kind(path.split('.').next().unwrap_or_default()).is_none() => {
            let far = async {
                remote::open().await.ok()?;
                ask(Request::Explain { path }, 3.0).await.ok()
            };
            match far.await {
                Some(Reply::Text(t)) => Ok(give(t)),
                _ => Err(Fault::new("NotFound", text).fix("kermanich explain")),
            }
        }
        Err(text) => Err(Fault::new("NotFound", text)),
    }
}
/// Types of clouds, where somebody has put them on this computer. A damaged file hides only itself.
fn types() {
    let own = std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config/kermanich/types.yaml"));
    let named = std::env::var_os("KERMANICH_TYPES").map(PathBuf::from);
    let all = match named {
        Some(n) => vec![n],
        None => own.into_iter().chain([PathBuf::from("/etc/kermanich/types.yaml")]).collect(),
    };
    if let Some(list) = all.iter().find(|l| l.exists())
        && let Err(e) = kermanich_types::install_from(list)
    {
        eprintln!("warning: the types of a cloud are not used: {}", clean(&e));
    }
}
/// For people and reports.
fn version() -> String {
    kermanich_proto::version::shown()
}

async fn get(what: Option<String>, namespace: Option<String>, output: Option<&str>, p: &Paint) -> Out {
    let (objects, one) = match &what {
        Some(w) if w.contains('/') => {
            let (namespace, label) = Named { object: w.clone(), namespace }.find().await?;
            let q = Request::Get { namespace: namespace.clone(), label: label.clone() };
            let Reply::Objects { objects, .. } = ask(q, SHORT).await? else { return Err(unexpected()) };
            if objects.is_empty() {
                return Err(Fault::new("NotFound", format!("there is no {label} in {namespace}")));
            }
            (objects, Some((namespace, label)))
        }
        _ => (list(what.as_deref().map(kind), namespace.as_deref().map(path)).await?.1, None),
    };
    let json = || match one {
        Some(_) => show::json_object(&objects[0]),
        None => objects.iter().map(show::json_object).collect(),
    };
    Ok((
        match output {
            Some("json") => format!("{:#}\n", json()),
            Some(_) => show::yaml(&Value::from_json(&json())),
            None => match &one {
                None => show::objects(&objects, p),
                Some((namespace, label)) => {
                    let q = Request::Copies { namespace: namespace.clone(), label: label.clone() };
                    // Most kinds have no copies, and the rest is worth showing without them.
                    let copies = match ask(q, SHORT).await {
                        Ok(Reply::Copies(c)) => c,
                        _ => vec![],
                    };
                    show::object(&objects[0], &copies, p)
                }
            },
        },
        0,
    ))
}

/// Passes output on as it comes. The exit code is that of the program, if it ended.
async fn session(q: Request) -> Out {
    let mut a = wire::ask::<_, Reply>(&sockets().join("client.sock"), &q).await.map_err(advice)?;
    let mut code = 0;
    while let Some(r) = a.next().await? {
        match r {
            Reply::Session(SessionEvent::Output { error, bytes, .. }) => {
                let sent = match error {
                    true => io::stderr().write_all(&bytes),
                    false => io::stdout().write_all(&bytes).and_then(|()| io::stdout().flush()),
                };
                if sent.is_err() {
                    break;
                }
            }
            Reply::Session(SessionEvent::Ended { exit_code, why }) => {
                code = exit_code.map_or(1, |c| c.clamp(0, 255) as u8);
                if !why.is_empty() && code != 0 {
                    eprintln!("{}", clean(&why));
                }
            }
            Reply::Done(_) => {}
            _ => return Err(unexpected()),
        }
    }
    Ok((String::new(), code))
}

/// From a hidden prompt, or one value from standard input. Never from an argument: those are visible
/// to every user of the machine and stay in the history of the shell.
fn read_values(keys: Vec<String>, exact: bool) -> Result<Vec<(String, Hidden)>, Fault> {
    if io::stdin().is_terminal() {
        let one = |k: String| {
            let v = rpassword::prompt_password(format!("Value of {k} (not shown): "));
            let v = Hidden::new(
                v.map_err(|e| usage(format!("cannot read from the terminal: {e}")))?.into_bytes(),
            );
            if v.reveal().is_empty() {
                Err(usage(format!("no value for {k}. Nothing was stored")))
            } else {
                Ok((k, v))
            }
        };
        return keys.into_iter().map(one).collect();
    }
    // Room from the start, so that growing leaves no copies behind.
    let mut b = zeroize::Zeroizing::new(Vec::with_capacity(128 << 10));
    let limit = (64 << 10) + 2;
    io::stdin().take(limit).read_to_end(&mut b).map_err(|e| usage(format!("standard input: {e}")))?;
    if b.len() > 64 << 10 {
        return Err(usage("a value has at most 64 KiB"));
    }
    values_of(keys, &mut b, exact)
}
/// `tls.crt=shop.crt`: everything in the file, as it is.
fn from_file(arg: &str) -> Result<(String, Hidden), Fault> {
    let (key, path) =
        arg.split_once('=').filter(|x| !x.0.is_empty() && !x.1.is_empty()).ok_or_else(|| {
            usage(format!("`--file {arg}` is not like tls.crt=shop.crt: the key, `=`, and the file"))
        })?;
    let failed = |e: io::Error| usage(format!("{path}: {e}. Nothing was stored"));
    let limit = (64 << 10) + 1;
    let mut b = zeroize::Zeroizing::new(Vec::with_capacity(limit));
    std::fs::File::open(path).map_err(failed)?.take(limit as u64).read_to_end(&mut b).map_err(failed)?;
    match b.len() {
        0 => Err(usage(format!("{path} is empty. Nothing was stored"))),
        n if n == limit => Err(usage(format!("{path} is too large: a value has at most 64 KiB"))),
        _ => Ok((key.to_owned(), Hidden::new(std::mem::take(&mut *b)))),
    }
}
fn read_map(from: impl Read) -> Result<Vec<(String, Hidden)>, Fault> {
    let mut b = zeroize::Zeroizing::new(Vec::with_capacity(128 << 10));
    from.take(128 << 10).read_to_end(&mut b).map_err(|e| usage(format!("standard input: {e}")))?;
    let all: std::collections::BTreeMap<String, String> = serde_json::from_slice(&b).map_err(|_| {
        usage("standard input is no JSON object with a text for each key. Nothing was stored")
    })?;
    if all.is_empty() || all.values().any(String::is_empty) {
        return Err(usage("standard input has a key without a value. Nothing was stored"));
    }
    Ok(all.into_iter().map(|(k, v)| (k, Hidden::new(v.into_bytes()))).collect())
}
/// One value is everything that came. Several are one line each, in the order of the keys.
fn values_of(
    keys: Vec<String>,
    b: &mut zeroize::Zeroizing<Vec<u8>>,
    exact: bool,
) -> Result<Vec<(String, Hidden)>, Fault> {
    if !(exact && keys.len() == 1) && b.last() == Some(&b'\n') {
        b.pop();
    }
    if let [key] = &keys[..] {
        if b.is_empty() {
            return Err(usage("standard input is empty. Nothing was stored"));
        }
        return Ok(vec![(key.clone(), Hidden::new(std::mem::take(&mut **b)))]);
    }
    let lines: Vec<&[u8]> = b.split(|c| *c == b'\n').collect();
    if lines.len() != keys.len() || lines.iter().any(|l| l.is_empty()) {
        let n = keys.len();
        return Err(usage(format!(
            "standard input needs one line for each of the {n} keys. Nothing was stored"
        )));
    }
    Ok(keys.into_iter().zip(lines).map(|(k, l)| (k, Hidden::new(l.to_vec()))).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;
    #[test]
    fn a_value_from_a_file() {
        let at = std::env::temp_dir().join(format!("kermanich-value-{}", std::process::id()));
        std::fs::write(&at, "a\nb\n").unwrap();
        let (k, v) = from_file(&format!("tls.crt={}", at.display())).unwrap();
        assert_eq!((k.as_str(), v.reveal()), ("tls.crt", &b"a\nb\n"[..]));
        std::fs::write(&at, "").unwrap();
        for bad in [format!("x={}", at.display()), "x".into(), "=x".into(), "x=".into(), "x=/no/such".into()]
        {
            assert!(from_file(&bad).is_err(), "{bad}");
        }
        std::fs::remove_file(&at).unwrap();
    }
    #[test]
    fn a_login_comes_whole_or_not_at_all() {
        let ask = |t: &str| {
            let r = read_map(t.as_bytes()).ok()?;
            Some(r.into_iter().map(|(k, v)| (k, String::from_utf8_lossy(v.reveal()).into_owned())).collect())
        };
        let want: Vec<_> = [("ca", "-\n-\n"), ("key", "k")].map(|(k, v)| (k.into(), v.into())).into();
        assert_eq!(ask(r#"{"key": "k", "ca": "-\n-\n"}"#), Some(want));
        for bad in ["", "{}", "k", r#"{"key": ""}"#, r#"{"key": 1}"#, r#"{"key": "k""#, r#"{"key": "k"} x"#] {
            assert_eq!(ask(bad), None, "{bad}");
        }
    }
    #[test]
    fn values_from_standard_input() {
        let of = |keys: &[&str], text: &str, exact| {
            let keys = keys.iter().map(|k| (*k).to_owned()).collect();
            let r = values_of(keys, &mut zeroize::Zeroizing::new(text.as_bytes().to_vec()), exact);
            r.ok().map(|l| l.iter().map(|(k, v)| (k.clone(), v.reveal().to_vec())).collect::<Vec<_>>())
        };
        let one = |t: &str| Some(vec![("a".to_owned(), t.as_bytes().to_vec())]);
        assert_eq!(of(&["a"], "x\ny\n", false), one("x\ny"));
        assert_eq!(of(&["a"], "x\n", true), one("x\n"));
        assert_eq!(of(&["a"], "\n", false), None);
        let two = Some(vec![("a".to_owned(), b"x".to_vec()), ("b".to_owned(), b"y".to_vec())]);
        assert_eq!((of(&["a", "b"], "x\ny\n", false), of(&["a", "b"], "x\ny", true)), (two.clone(), two));
        for bad in ["x\n", "x\n\n", "x\ny\nz\n", ""] {
            assert_eq!(of(&["a", "b"], bad, false), None, "{bad:?}");
        }
    }
    #[test]
    fn commands_are_well_formed() {
        Cli::command().debug_assert();
        for ok in [
            "kermanich setup --from /x --installation e2e --source file:///srv/shop.git --source https://h/x",
            "kermanich status --json",
            "kermanich get Postgres/orders -n /shop --json",
            "kermanich get",
            "kermanich exec Service/shop -n /shop -- ls -la /",
            "kermanich exec -it Service/shop -n /shop -- sh",
            "kermanich ui --end",
            "kermanich secret set Secret/x -n /shop --key k",
            "kermanich signin kj1.x",
            "kermanich signin --out",
            "kermanich person accept BCDF-GHJK --as ann",
            "kermanich person provider --issuer https://x --client c --secret Secret/s --console https://y --require hd=z",
            "kermanich approve op-1 op-2 --yes --key /x",
            "kermanich approve --plan 3f9a1c2b --yes",
            "kermanich sign abc",
            "kermanich approver add ann /x.pub --software -n /shop",
            "kermanich claim hold Volume/x --for 2h --reason because",
            "kermanich rollout back Service/shop -n /shop",
            "kermanich workflow run Workflow/release --set v=1",
            "kermanich operations --all",
            "kermanich cancel op-1",
            "kermanich source accept abc --target targets/dev",
            "kermanich node power list",
            "kermanich node power set m2 --address https://10.0.0.21 --secret Secret/bmc --fence automatic",
            "kermanich node power check m2",
            "kermanich node power forget m2",
            "kermanich node power on m2 --why repaired",
        ] {
            assert!(Cli::try_parse_from(ok.split(' ')).is_ok(), "{ok}");
        }
        // There is no way to give a value as an argument.
        for bad in [
            "kermanich secret set Secret/x --key k --value v",
            "kermanich secret set Secret/x --key k v",
            // Who switches something on says why, and a word that nobody knows is not taken for `ask`.
            "kermanich node power on m2",
            "kermanich node power set m2 --address https://10.0.0.21 --secret Secret/bmc --fence always",
        ] {
            assert!(Cli::try_parse_from(bad.split(' ')).is_err(), "{bad}");
        }
    }
    #[test]
    fn kinds_in_any_case() {
        assert_eq!((kind("service"), kind("Other")), ("Service".into(), "Other".into()));
        assert_eq!((path("shop"), path("/shop/")), ("/shop".into(), "/shop".into()));
    }
}
