//! `kermanich backup`, and the questions before a restore.
use crate::{
    Out, cluster,
    show::{clean, time},
    usage,
};
use clap::{Args, Subcommand};
use kermanich_backup::{
    Config, Credentials, clock,
    file::{RecoveryKey, WriterKey},
};
use kermanich_proto::{
    Fault,
    client::{Reply, Request},
    cluster::{ClusterReply, ClusterRequest},
};
use std::{
    io::{IsTerminal as _, Read as _, Write as _},
    os::unix::fs::OpenOptionsExt as _,
    path::PathBuf,
};
use zeroize::Zeroizing;

/// For a place that is not a folder.
#[derive(Args, Default)]
pub struct Bucket {
    /// Region of the bucket.
    #[arg(long, default_value = "us-east-1")]
    region: String,
    /// Another service that speaks S3: https://<host>
    #[arg(long)]
    endpoint: Option<String>,
    /// File with the authority (PEM) that signed the certificate of --endpoint. Then no other one is believed.
    #[arg(long, requires = "endpoint")]
    ca: Option<PathBuf>,
    /// File with `aws_access_key_id = …` and `aws_secret_access_key = …`. Without it the role of this machine
    /// in AWS counts.
    #[arg(long)]
    credentials: Option<PathBuf>,
    /// File with a second login for the place, in the same form. Only for a server that keeps hidden backups until
    /// their check was good, as `kermanich backup-server` does: with this login the weekly check writes down there that it was.
    #[arg(long, requires = "endpoint")]
    reader_credentials: Option<PathBuf>,
}
impl Bucket {
    fn config(self, to: String, key: WriterKey) -> Result<Config, Fault> {
        let whole =
            |p: PathBuf| std::fs::canonicalize(&p).map_err(|e| usage(format!("{}: {e}", p.display())));
        let credentials = match self.credentials {
            Some(p) => Credentials::File(whole(p)?),
            None => Credentials::Machine,
        };
        let (ca, reader) = (self.ca.map(whole).transpose()?, self.reader_credentials.map(whole).transpose()?);
        let (region, endpoint) = (self.region, self.endpoint);
        Ok(Config { to, region, endpoint, ca, credentials, reader, key, mark: None })
    }
}
#[derive(Subcommand)]
pub enum BackupCommand {
    /// Say where backups go, make the recovery key, and make the first backup. On every member.
    Setup {
        /// s3://<bucket>/<prefix>, or a folder on a disk of another machine.
        #[arg(long)]
        to: String,
        #[command(flatten)]
        bucket: Bucket,
        /// There is a recovery key already: ask for it, instead of making a new one.
        #[arg(long)]
        same_key: bool,
        /// Also into a folder on the disk of the installation itself, which is lost with it.
        #[arg(long)]
        same_disk: bool,
        /// Write the new recovery key into this file instead of showing it. Take the file away from here.
        #[arg(long, conflicts_with = "same_key")]
        key_file: Option<PathBuf>,
    },
    /// Make a backup now. Only the member that leads does it.
    Now {
        /// Nothing happens when nothing has changed.
        #[arg(long)]
        if_changed: bool,
    },
    /// For `kermanich upgrade`: whether this member has a good backup. The answer is JSON.
    #[command(hide = true)]
    Ready {
        /// If there is none, make it.
        #[arg(long)]
        make: bool,
    },
    /// The backups that exist.
    List,
    /// Give the courier the login of the place. A timer does it.
    #[command(hide = true)]
    Login,
    /// What the backups of volumes need from the member that leads. A timer does it.
    #[command(hide = true)]
    Volumes,
    /// Open a backup with the recovery key and restore its store for trial. Changes nothing.
    ///
    /// With a volume: the member that leads reads everything that is in the place for it, once. That can take hours, and
    /// the place may take money for it.
    Check {
        /// Without it the newest. Or a volume, such as Volume/uploads.
        name: Option<String>,
        /// Of the volume, such as /shop.
        #[arg(short, long, env = "KERMANICH_NAMESPACE")]
        namespace: Option<String>,
    },
    /// Write down everything that brings the files of a volume back without kermanich.
    ///
    /// A new folder with the password, and with the lines for the ordinary restic. The first time it asks for a signature,
    /// and works for an hour after that. As root on a member. Whoever has the folder can read the backups, so keep it with
    /// the recovery key.
    Key {
        /// Such as Volume/uploads.
        object: String,
        /// Such as /shop. Not needed when the name is unique.
        #[arg(short, long, env = "KERMANICH_NAMESPACE")]
        namespace: Option<String>,
        /// The new folder.
        #[arg(long)]
        to: PathBuf,
    },
    /// A namespace was deleted and is there again: it may read the backups of the volumes and databases
    /// that it had before.
    Adopt {
        /// As in /shop. It has to exist.
        namespace: String,
        /// The ID of the old one, if several had this name. Without it they are listed, and nothing happens.
        #[arg(long)]
        old: Option<String>,
        /// How you know that they belong to it.
        #[arg(long)]
        why: String,
    },
    /// The place from before is not read any more: after a restore, or after `backup setup` with another place.
    ///
    /// Until then backups of volumes come back from there as well, and nothing is written there. First it says which
    /// volumes have backups there. On every member. The backups themselves stay, and so does the file with the login.
    ForgetOld {
        /// Also when volumes have backups there. Nobody can bring those back from here any more.
        #[arg(long)]
        yes: bool,
    },
    /// After a restore: the machines from before are off for good, and work goes on here.
    Release {
        /// How you know that they are off.
        #[arg(long)]
        why: String,
        /// The machines that count as dead from now on. Without it they are listed, and nothing happens.
        #[arg(long, value_delimiter = ',')]
        dead: Vec<String>,
    },
}

/// From the terminal, hidden, or from standard input.
fn recovery_key() -> Result<RecoveryKey, Fault> {
    let mut t = Zeroizing::new(String::new());
    if std::io::stdin().is_terminal() {
        let typed = rpassword::prompt_password("Recovery key (not shown): ");
        *t = typed.map_err(|e| usage(format!("cannot read the recovery key: {e}")))?;
    } else {
        let r = std::io::stdin().take(4096).read_to_string(&mut t);
        r.map_err(|e| usage(format!("cannot read the recovery key: {e}")))?;
    }
    RecoveryKey::read(&t)
}
/// `None`: a restore goes on that has everything on this machine already.
pub fn restore(
    to: String,
    bucket: Bucket,
    installation: Option<String>,
    name: Option<String>,
) -> Result<Option<kermanich_setup::restore::Restore>, Fault> {
    if kermanich_setup::restore::begun()?.is_some() {
        return Ok(None);
    }
    let installation = installation.ok_or_else(|| usage("--installation <name>"))?;
    let key = recovery_key()?;
    let from = bucket.config(to, key.writer())?;
    Ok(Some(kermanich_setup::restore::Restore { from, installation, name, key }))
}
fn config() -> Result<Config, Fault> {
    let none = || usage("no backup is set up here").fix("kermanich backup setup --to <place>");
    kermanich_setup::backup::config()?.ok_or_else(none)
}
/// All that a person has to know before the files of one team are open to another.
fn adoption(a: &kermanich_proto::backup::Adoption) -> String {
    let at = |t: u64, none: &str| if t == 0 { none.to_owned() } else { time(t) };
    let some = |l: &[String]| l.iter().map(|t| clean(t).to_string()).collect::<Vec<_>>().join(", ");
    let readers = match a.readers.is_empty() {
        true => "everybody who reaches the core, because there are no roles yet".into(),
        false => some(&a.readers),
    };
    let files = match a.backups {
        0 => String::new(),
        n => format!(
            "backups    {n} of volumes, from {} to {}. The newest of each volume: {} MiB together\n",
            time(a.oldest),
            time(a.newest),
            a.bytes.div_ceil(1 << 20)
        ),
    };
    format!(
        "These backups go from one namespace to another with the same name, {}.\n\
         old        {}, made {}, deleted {}\n\
         new        {}, made {}\n\
         volumes    {}: {}\n\
         databases  {}: {}\n\
         {files}\
         read by    {readers}\n\
         \x20          and whoever can change its files: {}\n",
        clean(&a.namespace),
        a.old,
        at(a.made, "at a time that is not known"),
        at(a.deleted, "a moment ago, or something of it is still in the trash"),
        a.new,
        at(a.new_made, "at a time that is not known"),
        a.volumes.len(),
        some(&a.volumes),
        a.databases.len(),
        some(&a.databases),
        clean(&a.files),
    )
}
/// The private half is shown once and is nowhere else. Whoever loses it has no backups.
fn new_key(file: Option<PathBuf>) -> Result<WriterKey, Fault> {
    let k = RecoveryKey::fresh()?;
    let text = k.text();
    if let Some(p) = file {
        let f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o400).open(&p);
        f.and_then(|mut f| writeln!(f, "{}", *text).and_then(|()| f.sync_all()))
            .map_err(|e| usage(format!("{}: {e}", p.display())))?;
        eprintln!("The recovery key is in {}. Take it away from this machine.", p.display());
        return Ok(k.writer());
    }
    if !std::io::stdin().is_terminal() || !std::io::stderr().is_terminal() {
        return Err(
            usage("nobody is here to write the recovery key down").fix("use a terminal, or --key-file")
        );
    }
    eprintln!(
        "\nThis is the recovery key. Without it nobody can open a backup, and it is not stored on any \
         machine.\nWrite it down, and keep it away from here:\n\n  {}\n",
        *text
    );
    let end = text.rsplit('-').next().unwrap_or("").to_owned();
    for _ in 0..3 {
        eprint!("To go on, type its last four characters: ");
        let mut l = String::new();
        let _ = std::io::stdin().read_line(&mut l);
        if l.trim().eq_ignore_ascii_case(&end) {
            return Ok(k.writer());
        }
    }
    Err(usage("nothing was set up"))
}
fn installation() -> Result<String, Fault> {
    Ok(kermanich_setup::member::installation()?.0)
}

pub async fn run(c: BackupCommand, json: bool) -> Out {
    let mut say = |l: String| eprintln!("{l}");
    match c {
        BackupCommand::Setup { to, bucket, same_key, same_disk, key_file } => {
            kermanich_setup::backup::free(&to)?;
            let old = kermanich_setup::backup::config()?.map(|c| c.key);
            let key = match old.filter(|_| key_file.is_none()) {
                _ if same_key => recovery_key()?.writer(),
                Some(k) => k,
                None => {
                    // A wrong address must not cost somebody a key on paper.
                    let test = bucket_of(&to, &bucket)?.marked()?;
                    test.place(&installation()?)?.list().await?;
                    new_key(key_file)?
                }
            };
            kermanich_setup::backup::configure(&bucket.config(to, key)?.marked()?, same_disk).await?;
            kermanich_setup::backup::login().await?;
            let made = kermanich_setup::backup::now(true, &mut say).await?;
            let first = match made {
                Some(_) => "A backup is made every 15 minutes when something changed.",
                None => {
                    "This member is ready, but it does not lead. NO BACKUP WAS MADE. Set it up on the one that leads as well."
                }
            };
            Ok((format!("{first}\nOn each other member: kermanich backup setup --to … --same-key\n"), 0))
        }
        BackupCommand::Now { if_changed } => {
            let b = kermanich_setup::backup::now(!if_changed, &mut say).await?;
            Ok((b.map_or_else(String::new, |b| format!("{}\n", b.name)), 0))
        }
        BackupCommand::Ready { make } => {
            let r = kermanich_setup::backup::ready_for_upgrade(make, &mut say).await?;
            Ok((format!("{}\n", serde_json::to_string(&r).map_err(|e| usage(e.to_string()))?), 0))
        }
        BackupCommand::Login => kermanich_setup::backup::login().await.map(|()| (String::new(), 0)),
        BackupCommand::Volumes => {
            kermanich_setup::volumes::chores(&mut |l| eprintln!("{l}")).await.map(|()| (String::new(), 0))
        }
        BackupCommand::List => {
            let all = config()?.place(&installation()?)?.list().await?;
            if json {
                let l: Vec<_> = all.iter().map(|f| serde_json::json!({"name": f.name, "time": f.time, "revision": f.revision, "size": f.size})).collect();
                return Ok((format!("{:#}\n", serde_json::Value::from(l)), 0));
            }
            let line = |f: &kermanich_backup::Found| {
                format!("{}  revision {}, {} KiB  {}\n", clock(f.time), f.revision, f.size >> 10, f.name)
            };
            Ok((all.iter().map(line).collect(), 0))
        }
        BackupCommand::Check { name: Some(object), namespace } if object.starts_with("Volume/") => {
            let (namespace, label) = crate::Named { object, namespace }.find().await?;
            cluster::cluster(ClusterRequest::CheckBackups { namespace, label: label.clone() }).await?;
            let t = format!("It begins within five minutes. The result: kermanich get {label}\n");
            Ok((t, 0))
        }
        BackupCommand::Key { object, namespace, to } => {
            let (namespace, label) = crate::Named { object, namespace }.find().await?;
            match kermanich_setup::volumes::hand_out(namespace.clone(), &label, &to).await {
                Err(f) if f.code == "NeedsSignature" => {
                    let q = Request::Operate { namespace, label, operation: "backup-key".into() };
                    let Reply::Done(t) = crate::ask(q, crate::SHORT).await? else {
                        return Err(crate::unexpected());
                    };
                    Ok((format!("{t}\nAfter that, run this command again.\n"), 0))
                }
                r => Ok((format!("{}\nThis text is in {} too.\n", r?, to.join("README.txt").display()), 0)),
            }
        }
        BackupCommand::Check { name, .. } => {
            let (c, key) = (config()?, recovery_key()?);
            let d = PathBuf::from("/var/lib/kermanich-check");
            let _ = std::fs::remove_dir_all(&d);
            std::os::unix::fs::DirBuilderExt::mode(&mut std::fs::DirBuilder::new(), 0o700)
                .create(&d)
                .map_err(|e| usage(format!("{}: {e}", d.display())))?;
            let r = kermanich_setup::backup::check(&c, &installation()?, name.as_deref(), &key, &d).await;
            let _ = std::fs::remove_dir_all(&d);
            Ok((r?, 0))
        }
        BackupCommand::Adopt { namespace, old, why } => {
            let old =
                old.map(|t| kermanich_model::Id::parse(&t).ok_or_else(|| usage(format!("`{t}` is no ID"))));
            let old = old.transpose()?;
            let ask = async |seen| {
                let (namespace, old, reason) = (namespace.clone(), old.clone(), why.clone());
                match cluster::cluster(ClusterRequest::AdoptBackups { namespace, old, reason, seen }).await? {
                    ClusterReply::Adoption(a) => Ok(*a),
                    _ => Err(crate::unexpected()),
                }
            };
            let a = ask(None).await?;
            eprint!("{}\nType `{}` to give them to it: ", adoption(&a), clean(&a.namespace));
            let mut typed = String::new();
            std::io::stdin().read_line(&mut typed).map_err(|e| usage(e.to_string()))?;
            if typed.trim() != a.namespace {
                return Err(usage("not confirmed. Nothing was given"));
            }
            ask(Some(a)).await?;
            Ok((
                format!(
                    "Volumes of {namespace} can begin with them now: `from: Volume/<name>@backup/<moment>`. A wrong moment shows the newest\n"
                ),
                0,
            ))
        }
        BackupCommand::ForgetOld { yes } => {
            let Some(old) = kermanich_setup::backup::before()? else {
                return Ok(("This member reads from no place from before.\n".into(), 0));
            };
            let q = ClusterRequest::BackupsIn { place: old.to.clone() };
            let ClusterReply::BackupsIn(all) = cluster::cluster(q).await? else {
                return Err(crate::unexpected());
            };
            // The same place again as the one for new backups: its login is there twice, and one of them stays.
            let again = kermanich_setup::backup::config()?.is_some_and(|c| c.to == old.to);
            if !all.is_empty() && !yes && !again {
                let list: Vec<String> = all.iter().map(|n| clean(n).to_string()).collect();
                return Err(usage(format!(
                    "{} volumes have backups in {}: {}",
                    list.len(),
                    old.to,
                    list.join(", ")
                ))
                .fix("wait until they have enough new ones. To give them up: --yes"));
            }
            kermanich_setup::backup::forget_old().await?;
            Ok((format!("{} is not read any more. On each other member: the same command\n", old.to), 0))
        }
        BackupCommand::Release { why, dead } => {
            cluster::cluster(ClusterRequest::Release { reason: why, dead }).await?;
            Ok(("Work goes on here. Look at: kermanich status, kermanich node list\n".into(), 0))
        }
    }
}
fn bucket_of(to: &str, b: &Bucket) -> Result<Config, Fault> {
    let (region, endpoint, credentials) = (b.region.clone(), b.endpoint.clone(), b.credentials.clone());
    let copy = Bucket { region, endpoint, ca: b.ca.clone(), credentials, reader_credentials: None };
    copy.config(to.into(), RecoveryKey::fresh()?.writer())
}
