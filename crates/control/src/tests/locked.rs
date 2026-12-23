//! A machine whose agent speaks, but whose keys do not open: found when a TPM took power cuts for guesses.
use super::{alerts::*, cluster::*, *};
use crate::{
    nodes::{MachineRow, NodeState},
    world::sleep_ms,
};
use kermanich_proto::{
    cluster::{ClusterRequest, NodeView},
    tls::SecretKey,
};

const WHY: &str = "node.key.cred does not open now: the TPM refuses everything for a while";
/// The agent starts again, and its programs run on. Empty: its keys open.
fn agent_says(w: &mut World4, i: usize, why: &str) {
    w.nodes[i].0.state.lock().unwrap().locked = why.into();
    w.connect(i);
}
async fn listed(w: &World4, name: &str) -> NodeView {
    w.ask(ClusterRequest::Nodes).await.unwrap().into_iter().find(|n| n.name == name).unwrap()
}
fn row(w: &World4, i: usize) -> MachineRow {
    w.core().db.view().row(w.nodes[i].0.id.as_str()).unwrap()
}
fn copies(w: &World4, i: usize) -> Vec<Id> {
    w.nodes[i].0.see(|s| s.copies.iter().filter(|c| !c.1.stop).map(|c| c.0.clone()).collect())
}
/// Whether the others are told to look for it in the tunnel.
fn is_peer(w: &World4, of: usize, who: usize) -> bool {
    w.nodes[of].0.see(|s| {
        s.network.as_ref().unwrap().peers.iter().any(|p| p.node == w.nodes[who].0.id && !p.key.is_empty())
    })
}

#[test]
fn a_wrong_name_in_its_settings_is_shown_and_changes_nothing() {
    paused(async {
        let mut w = World4::new(17, 2).await;
        let said = "node.yaml:2: `volumeGruop` is not known here. Did you mean `volumeGroup`?";
        w.nodes[1].0.state.lock().unwrap().unknown = vec![said.into()];
        w.connect(1);
        sleep_ms(5_000).await;
        let n = listed(&w, "n2").await;
        assert_eq!((n.state.as_str(), n.why.as_str()), ("ready", said));
        assert_eq!(listed(&w, "n1").await.why, "");
        // Corrected, and the agent started again.
        w.nodes[1].0.state.lock().unwrap().unknown.clear();
        w.connect(1);
        sleep_ms(5_000).await;
        assert_eq!(listed(&w, "n2").await.why, "");
    });
}
#[test]
fn a_machine_that_cannot_open_its_keys_gets_nothing_new_and_loses_nothing() {
    paused(async {
        let mut w = World4::new(3, 3).await;
        let web = |n: u32| program("Service", "web", "web", &format!("  copies: {n}\n"));
        let agent = program("NodeService", "agent", "agent", "");
        begin(&w, &(web(3) + &agent), "").await;
        w.ready(60, "Service/web").await;
        w.ready(60, "NodeService/agent").await;
        let before = copies(&w, 1);
        assert_eq!(before.len(), 2);

        agent_says(&mut w, 1, WHY);
        w.until(10, "the core knows", || row(&w, 1).locked.is_some()).await;
        let n = listed(&w, "n2").await;
        assert_eq!(n.state, "locked");
        assert!(n.why.contains("gets nothing new") && n.why.contains(WHY), "{}", n.why);
        let since = row(&w, 1).locked.unwrap().since;

        // Room for more is only looked for on the others. What is there stays, and the others go on asking for
        // it in the tunnel, which the kernel may still have.
        w.apply(&(telemetry("") + &web(7) + &agent)).await;
        w.ready(120, "Service/web").await;
        sleep_ms(30 * 60_000).await;
        assert_eq!((copies(&w, 1), w.state(1)), (before.clone(), NodeState::Ready));
        assert!(is_peer(&w, 0, 1) && is_peer(&w, 2, 1));
        assert!(w.object("Service/web").is_ready() && w.object("NodeService/agent").is_ready());
        let told: Vec<_> = got(&w).iter().flat_map(|g| names(g, "alerts")).collect();
        assert_eq!(told, ["machine:n2/keys"]);
        let text = got(&w)[0].to_string();
        assert!(
            text.contains("do not open") && !text.contains(WHY),
            "what a machine says is not sent: {text}"
        );

        // Another member leads, and the agent dials again and again.
        w.start();
        sleep_ms(60_000).await;
        assert_eq!(row(&w, 1).locked.unwrap().since, since, "it is the same trouble");
        assert_eq!(listed(&w, "n2").await.state, "locked");

        agent_says(&mut w, 1, "");
        w.until(10, "it is over by itself", || row(&w, 1).locked.is_none()).await;
        assert_eq!(listed(&w, "n2").await.state, "ready");
        // Spreading may bring one back at once. Nothing that was there has gone.
        assert!(before.iter().all(|c| copies(&w, 1).contains(c)));
        w.apply(&(telemetry("") + &web(9) + &agent)).await;
        w.until(120, "it gets new ones again", || copies(&w, 1).len() > 2).await;
        sleep_ms(15 * 60_000).await;
        assert!(got(&w).iter().any(|g| names(g, "ended") == ["machine:n2/keys"]), "{:?}", got(&w));
        w.fine();
    });
}
#[test]
fn what_waits_for_it_says_why() {
    paused(async {
        let mut w = World4::new(4, 1).await;
        agent_says(&mut w, 0, WHY);
        w.until(10, "the core knows", || row(&w, 0).locked.is_some()).await;
        w.apply(&program("Service", "web", "web", "")).await;
        w.until(60, "it says why", || w.why("Service/web").contains(WHY)).await;
        assert_eq!(copies(&w, 0), Vec::<Id>::new());
        agent_says(&mut w, 0, "");
        w.ready(60, "Service/web").await;
    });
}
/// The agent of the release before does not say why. It only comes without the key that it had.
#[test]
fn an_older_agent_only_leaves_its_key_out() {
    paused(async {
        let mut w = World4::new(5, 2).await;
        assert!(row(&w, 1).key.is_none() && row(&w, 1).locked.is_none(), "it never had one");
        w.nodes[1].0.hello.key = Some(SecretKey::fresh().public());
        w.connect(1);
        w.until(10, "its key is known", || row(&w, 1).key.is_some()).await;
        assert!(row(&w, 1).locked.is_none());
        let had = w.nodes[1].0.hello.clone();
        (w.nodes[1].0.hello.key, w.nodes[1].0.hello.tunnel_key) = (None, String::new());
        w.connect(1);
        w.until(10, "the core notices", || row(&w, 1).locked.is_some()).await;
        assert!(row(&w, 1).key.is_some() && is_peer(&w, 0, 1), "nothing is forgotten");
        w.nodes[1].0.hello = had;
        w.connect(1);
        w.until(10, "it is over", || row(&w, 1).locked.is_none()).await;
    });
}
#[test]
fn an_address_that_moves_goes_to_a_machine_with_keys_if_there_is_one() {
    paused(async {
        let mut w = World4::new(6, 2).await;
        w.apply("---\nkind: Entry\nname: public\nspec: {addresses: [10.0.0.80], announce: {l2: {}}}\n").await;
        let out = |w: &World4| {
            w.nodes[0]
                .0
                .see(|s| s.moving.as_ref().unwrap().machines.iter().map(|m| m.out).collect::<Vec<_>>())
        };
        w.until(20, "both may have it", || out(&w) == [false, false]).await;
        agent_says(&mut w, 1, WHY);
        w.until(20, "the other one", || out(&w) == [false, true]).await;
        agent_says(&mut w, 0, WHY);
        w.until(20, "better than nobody", || out(&w) == [false, false]).await;
        agent_says(&mut w, 1, "");
        w.until(20, "it is well again", || out(&w) == [true, false]).await;
    });
}
