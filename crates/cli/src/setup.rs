//! The options of `kermanich setup`, and where its programs come from.
use crate::{Out, backup, release, usage};
use clap::Args;
use std::path::PathBuf;

#[derive(Args)]
pub struct Setup {
    #[command(flatten)]
    source: release::Source,
    /// Folder with a release, from `kermanich release get`, or with programs that you built. Without it the
    /// release of this program is downloaded.
    #[arg(long)]
    from: Option<PathBuf>,
    /// Name of a new installation.
    #[arg(long)]
    installation: Option<String>,
    /// A new installation for tests. Only there do patches and test environments exist. This never changes: for
    /// production, set up another one.
    #[arg(long, conflicts_with = "restore")]
    test: bool,
    /// Repository to trust, with all of its `targets/`. Can be repeated.
    #[arg(long = "source")]
    sources: Vec<String>,
    /// Address under which other machines reach this one. Needed for more than one. A new member finds it by
    /// itself.
    #[arg(long)]
    address: Option<std::net::Ipv4Addr>,
    /// Token from `kermanich member add` or `kermanich node add`: this machine joins the others, as a member of the
    /// store or only to run programs. It shows a code, and is taken in once a person has typed that there.
    #[arg(long, alias = "member", value_name = "TOKEN")]
    join: Option<String>,
    /// The keys as a file from `kermanich member kit`, if they are not to go over the network.
    #[arg(long, requires = "join")]
    kit: Option<PathBuf>,
    /// Bring the installation back from a backup, on this empty machine: s3://<bucket>/<prefix> or a
    /// folder. Asks for the recovery key.
    #[arg(long, requires = "installation", conflicts_with_all = ["join", "kit", "sources"])]
    restore: Option<String>,
    /// Which backup, from `kermanich backup list`. Without it the newest.
    #[arg(long, requires = "restore")]
    backup: Option<String>,
    #[command(flatten)]
    bucket: backup::Bucket,
    /// Empty disk for the store and OpenBao alone, such as /dev/vdb. It is formatted. Also later, for
    /// an installation that is in use: the core is off while its files are copied.
    #[arg(long, value_name = "DEVICE")]
    store_disk: Option<PathBuf>,
    /// A new machine that only keeps the store. Later: `kermanich node close` and `open`.
    #[arg(long)]
    no_programs: bool,
    /// Make this machine ready to be an image, for the machines of a NodeGroup: only packages and programs. Nothing
    /// runs here, and it gets no name and no keys.
    #[arg(long, conflicts_with_all = ["installation", "test", "sources", "address", "join", "kit", "restore", "store_disk", "no_programs"])]
    image: bool,
}

pub async fn run(s: Setup) -> Out {
    let (mut member, mut join) = (None, None);
    if let Some(t) = &s.join {
        member = kermanich_proto::cluster::MemberToken::read(t);
        join = kermanich_setup::Joins::read(t);
        if member.is_none() && join.is_none() {
            return Err(usage(
                "this is not a token from `kermanich member add` or `kermanich node add`, or a part is missing",
            ));
        }
        if member.as_ref().is_some_and(|t| t.cores.is_empty())
            || join.as_ref().is_some_and(kermanich_setup::Joins::names_nobody)
        {
            return Err(usage("this token names no machine to talk to. Nothing was changed here")
                .fix("make a new one where it came from: kermanich member add, or kermanich node add"));
        }
    }
    if join.is_some()
        && (s.kit.is_some() || s.store_disk.is_some() || !s.sources.is_empty() || s.address.is_some())
    {
        return Err(usage(
            "with this token the machine only runs programs, so it needs no keys, store, address or sources",
        )
        .fix("for a member of the store: kermanich member add <name>"));
    }
    let restore = s.restore.map(|to| backup::restore(to, s.bucket, s.installation.clone(), s.backup));
    let restore = restore.transpose()?.flatten();
    // Here and not only in setup: nobody wants to wait for a download first.
    kermanich_setup::fits()?;
    let programs = match join.is_some() && s.from.is_none() && kermanich_setup::is_plain_installed() {
        true => None,
        false => release::for_setup(&s.source, s.from.as_deref())?,
    };
    let o = kermanich_setup::Options {
        from: programs.as_ref().map(|p| p.folders[0].clone()),
        installation: s.installation,
        test: s.test,
        sources: s.sources,
        address: s.address,
        member,
        join,
        kit: s.kit,
        restore,
        origin: programs.as_ref().map(|p| p.origin.clone()).unwrap_or_default(),
        store_disk: s.store_disk,
        no_programs: s.no_programs,
        image: s.image,
    };
    kermanich_setup::run(o, &mut |l| eprintln!("{l}")).await?;
    if let Some(p) = programs {
        p.done();
    }
    Ok((String::new(), 0))
}
