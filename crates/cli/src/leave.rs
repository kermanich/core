//! `kermanich member leave`: this machine gives up the store and goes on running programs.
use crate::{Out, cluster::cluster, dead::line, unexpected, usage};
use kermanich_proto::{
    Fault,
    cluster::{ClusterReply, ClusterRequest},
};
use kermanich_setup::leave::Leaves;
use std::{io::IsTerminal as _, time::Duration};

pub async fn leave(yes: bool) -> Out {
    let me = Leaves::look()?;
    let member = me.is_member().await?;
    if !yes {
        if !std::io::stdin().is_terminal() {
            return Err(usage("nobody is here to confirm it").fix("use a terminal, or --yes"));
        }
        eprint!(
            "{} leaves the store of {}. The other members keep everything.\n\
             On this machine these are deleted: its copy of the store, of the secrets, and all keys of the \
             installation.\nIts programs run on, and so do their disks.\n\n",
            me.name, me.installation
        );
        if line(&format!("Type {} to go on: ", me.name))? != me.name {
            return Err(usage("this is not its name, so nothing was done"));
        }
    }
    let mut cut_off = false;
    if member {
        let ClusterReply::Members(all) = cluster(ClusterRequest::Members).await? else {
            return Err(unexpected());
        };
        if all.iter().any(|m| m.leads && m.name == me.name) {
            eprintln!("Another member takes the lead");
            cluster(ClusterRequest::HandOver).await?;
        }
        cut_off = !retire(&me.name).await?;
        let mut left = 30;
        while me.is_member().await? {
            left -= 1;
            if left == 0 {
                return Err(Fault::new("Late", "the others still count this machine as a member")
                    .fix("run this again. Nothing was deleted"));
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    }
    me.clean(&mut |l| eprintln!("{l}")).await?;
    let mut t = format!("{0} only runs programs now. Back: kermanich member add {0}, on a member\n", me.name);
    if cut_off {
        t += &format!(
            "Its answer was lost, so OpenBao may still count this machine. On a member: kermanich member retire {}\n",
            me.address
        );
    }
    Ok((t, 0))
}
/// The answer can get lost: the core here learns that it is out while it passes it on. `false` then: whether OpenBao was
/// asked as well is not known, and nobody answers this machine any more.
async fn retire(name: &str) -> Result<bool, Fault> {
    match cluster(ClusterRequest::RetireMember { name: name.into() }).await {
        Err(f) if ["Interrupted", "Timeout", "Unreachable", "NoLeader"].contains(&f.code.as_str()) => {
            eprintln!("{}. Asking the others", f.text);
            Ok(false)
        }
        r => r.map(|_| true),
    }
}
