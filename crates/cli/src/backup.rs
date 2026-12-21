//! `kermanich backup`, and the questions before a restore.
use crate::{Out, cluster, usage};
use clap::{Args, Subcommand};
use kermanich_backup::{
    Config, Credentials, clock,
    file::{RecoveryKey, WriterKey},
};
use kermanich_proto::{Fault, cluster::ClusterRequest};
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
    /// File with `aws_access_key_id = …` and `aws_secret_access_key = …`. Without it the role of this machine
    /// in AWS counts.
    #[arg(long)]
    credentials: Option<PathBuf>,
}
impl Bucket {
    fn config(self, to: String, key: WriterKey) -> Result<Config, Fault> {
        let credentials = match self.credentials {
            Some(p) => Credentials::File(
                std::fs::canonicalize(&p).map_err(|e| usage(format!("{}: {e}", p.display())))?,
            ),
            None => Credentials::Machine,
        };
        Ok(Config { to, region: self.region, endpoint: self.endpoint, credentials, key, mark: None })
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
    /// The backups that exist.
    List,
    /// Open a backup with the recovery key and restore its store for trial. Changes nothing.
    Check {
        /// Without it the newest.
        name: Option<String>,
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
        BackupCommand::Check { name } => {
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
        BackupCommand::Release { why, dead } => {
            cluster::cluster(ClusterRequest::Release { reason: why, dead }).await?;
            Ok(("Work goes on here. Look at: kermanich status, kermanich node list\n".into(), 0))
        }
    }
}
fn bucket_of(to: &str, b: &Bucket) -> Result<Config, Fault> {
    let copy =
        Bucket { region: b.region.clone(), endpoint: b.endpoint.clone(), credentials: b.credentials.clone() };
    copy.config(to.into(), RecoveryKey::fresh()?.writer())
}
