//! `kermanich member alone`: the others are lost for good, and this member goes on without them.
use crate::{Out, clean, cluster::cluster, dead::line, usage};
use kermanich_proto::{
    Fault,
    cluster::{ClusterReply, ClusterRequest},
};
use kermanich_setup::alone::Alone;
use std::{io::IsTerminal as _, process::Command, time::Duration};

pub async fn alone(yes: bool) -> Out {
    let me = Alone::look()?;
    if !yes {
        if !std::io::stdin().is_terminal() {
            return Err(usage("nobody is here to confirm it").fix("use a terminal, or --yes"));
        }
        let others: Vec<_> = me.others.iter().map(|a| a.to_string()).collect();
        eprint!(
            "{} becomes the only member, for the store and for the secrets.\n\
             Nobody answers at: {}\n\
             They must be off for good: they can never come back with their old data.\n\
             What only they had is lost. That is usually nothing, or the last second.\n\n",
            me.name,
            others.join(", ")
        );
        if line(&format!("Type {} to go on: ", me.name))? != me.name {
            return Err(usage("this is not its name, so nothing was done"));
        }
    }
    let no = |e: std::io::Error| Fault::new("Store", e.to_string());
    // The files of the store belong to that user, and stay so.
    let repair = || {
        let me = std::env::current_exe().map_err(no)?;
        let mut c = Command::new("runuser");
        c.args(["-u", "kermanich", "--"]).arg(me).args(["store", "recover", "--yes"]);
        let o = c.output().map_err(no)?;
        let text = |b: &[u8]| String::from_utf8_lossy(b).lines().map(clean).collect::<Vec<_>>();
        if !o.status.success() {
            return Err(Fault::new("Store", text(&o.stderr).join(" "))
                .fix("nothing is lost: the copy is beside the data. See `kermanich store --help`"));
        }
        // Its last line says how to start the core, which happens here.
        text(&o.stdout).iter().filter(|l| !l.starts_with("Start it:")).for_each(|l| eprintln!("{l}"));
        Ok(())
    };
    me.go(repair, &mut |l| eprintln!("{l}"))?;
    for _ in 0..90 {
        if let Ok(ClusterReply::Members(all)) = cluster(ClusterRequest::Members).await
            && all.len() == 1
            && all[0].leads
        {
            let t = "It leads alone. Next:\n  kermanich node list                 the lost machines are listed as lost\n  \
                     kermanich node confirm-dead <name>  for each, so that its work starts elsewhere\n  \
                     kermanich member add <name>         until there are three again\n";
            return Ok((t.into(), 0));
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    Err(Fault::new("Late", "the core does not lead yet").fix("journalctl -u kermanich-core -u openbao -n 50"))
}
