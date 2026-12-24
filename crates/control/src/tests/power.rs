//! Machines that are switched off through their controllers, and controllers that lie, hang and answer late.
use super::{cluster::*, node::FakeNode, *};
use crate::{
    db::{OpKind, OpRow},
    nodes::{MachineRow, NodeState},
    power::{Member, Outward, PowerRow},
    world::sleep_ms,
};
use kermanich_model::Id;
use kermanich_proto::{
    BoxFuture,
    approval::NAMESPACE,
    cluster::{ClusterReply, ClusterRequest, PowerControl, PowerView},
    secrets::Hidden,
};
use serde_json::json;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum How {
    Honest,
    /// Nothing comes back, for 15 s.
    Silent,
    /// The order is answered by nothing, and works 40 s later.
    Late,
    /// It says yes, and does nothing.
    Deaf,
    /// 404 for everything.
    Lost,
    /// Every second reading says `Off`, whatever is true.
    Flips,
    /// 500 to the order, which works all the same.
    Upset,
    /// It says `Off` while the machine runs.
    Liar,
    /// Behind this address is another machine now, and that one is off.
    Other,
}
pub struct Bmc {
    pub node: FakeNode,
    pub net: Arc<Mutex<BTreeSet<Id>>>,
    pub how: How,
    /// Works later.
    pub due: Option<u64>,
    pub reads: u64,
    pub orders: Vec<String>,
}
impl Bmc {
    fn act(&mut self, what: &str, now: u64) {
        let on = what == "On";
        self.net.lock().unwrap().retain(|n| *n != self.node.id);
        if on {
            self.net.lock().unwrap().insert(self.node.id.clone());
            self.node.boot(now);
        } else {
            self.node.state.lock().unwrap().off = true;
        }
    }
}
/// All of them, as the core reaches them.
#[derive(Default)]
pub struct Controllers {
    pub all: Mutex<BTreeMap<String, Bmc>>,
    pub members: Mutex<Option<Vec<Member>>>,
    pub boot: Mutex<String>,
    pub world: Mutex<Option<World>>,
}
const LOGIN: &str = "Basic cm9vdDptYWRlIGZvciB0aGlzIHRlc3Q=";
impl Outward for Controllers {
    fn call<'a>(
        &'a self,
        method: &'a str,
        url: &'a str,
        _: Option<&'a str>,
        headers: Vec<(&'static str, Hidden)>,
        body: Vec<u8>,
    ) -> BoxFuture<'a, Result<(u16, Vec<u8>), String>> {
        Box::pin(async move {
            let login = headers.iter().find(|h| h.0 == "authorization").expect("a login");
            assert_eq!(login.1.reveal(), LOGIN.as_bytes());
            let (host, path) = url.strip_prefix("https://").unwrap().split_once('/').unwrap();
            let now = self.world.lock().unwrap().as_ref().unwrap().now();
            let how = self.all.lock().unwrap().get(host).map(|b| b.how);
            if matches!(how, None | Some(How::Silent)) {
                sleep_ms(15_000).await;
                return Err("no answer in time".into());
            }
            if how == Some(How::Late) && method == "POST" {
                {
                    let mut all = self.all.lock().unwrap();
                    let b = all.get_mut(host).unwrap();
                    b.due = Some(now + 40_000);
                    b.orders.push("late".into());
                }
                sleep_ms(15_000).await;
                return Err("no answer in time".into());
            }
            let mut all = self.all.lock().unwrap();
            let b = all.get_mut(host).unwrap();
            if b.due.is_some_and(|d| d <= now) {
                b.due = None;
                b.act("ForceOff", now);
            }
            if b.how == How::Lost {
                return Ok((404, b"{}".to_vec()));
            }
            if method == "POST" {
                assert_eq!(path, "redfish/v1/Systems/1/Actions/ComputerSystem.Reset");
                let what = serde_json::from_slice::<serde_json::Value>(&body).unwrap()["ResetType"].clone();
                let what = what.as_str().unwrap().to_owned();
                if b.how != How::Deaf {
                    b.act(&what, now);
                }
                b.orders.push(what);
                return Ok((if b.how == How::Upset { 500 } else { 204 }, vec![]));
            }
            if path == "redfish/v1/Systems" {
                return Ok((
                    200,
                    json!({"Members": [{"@odata.id": "/redfish/v1/Systems/1"}]}).to_string().into(),
                ));
            }
            assert_eq!(path, "redfish/v1/Systems/1");
            b.reads += 1;
            let off = match b.how {
                How::Liar | How::Other => true,
                How::Flips => b.reads.is_multiple_of(2),
                _ => b.node.see(|s| s.off),
            };
            let mut id = b.node.hello().hardware.clone();
            if b.how == How::Other {
                id.replace_range(0..4, "ffff");
            }
            let answer = json!({"PowerState": if off { "Off" } else { "On" }, "UUID": id.to_uppercase(),
                "Actions": {"#ComputerSystem.Reset": {
                    "target": "/redfish/v1/Systems/1/Actions/ComputerSystem.Reset",
                    "ResetType@Redfish.AllowableValues": ["On", "ForceOff", "GracefulShutdown"]}}});
            Ok((200, answer.to_string().into()))
        })
    }
    fn certificate<'a>(&'a self, _: &'a str) -> BoxFuture<'a, Result<String, String>> {
        Box::pin(async { Ok("ab".repeat(32)) })
    }
    fn members(&self) -> Vec<Member> {
        let all = self.members.lock().unwrap().clone();
        all.unwrap_or_else(|| vec![Member { name: "core".into(), address: None }])
    }
    fn boot(&self) -> String {
        self.boot.lock().unwrap().clone()
    }
}

/// No disks, so a number can go elsewhere as soon as there is a proof.
const SET: &str = "  copies: 3\n";
async fn power(w: &World4, q: ClusterRequest) -> Result<Vec<PowerView>, Fault> {
    match w.core().ask(Request::Cluster(q)).await? {
        Reply::Cluster(ClusterReply::Power(p)) => Ok(p),
        x => panic!("{x:?}"),
    }
}
fn control(n: usize, automatic: bool) -> PowerControl {
    PowerControl {
        address: format!("https://bmc{n}"),
        system: String::new(),
        secret: ("/x".into(), "Secret/bmc".into()),
        certificate: None,
        automatic,
    }
}
/// Every machine has a controller, and a set of numbered copies runs.
async fn begin(seed: u64, count: u8, automatic: bool) -> World4 {
    begin_with(seed, count, automatic, "").await
}
async fn begin_with(seed: u64, count: u8, automatic: bool, more: &str) -> World4 {
    let w = World4::new(seed, count).await;
    w.apply(
        &("---\nkind: Secret\nname: bmc\nspec: {source: {import: {keys: [username, password]}}}\n"
            .to_owned()
            + &program("StatefulService", "set", "db", SET)
            + more),
    )
    .await;
    let word = |t: &str| Hidden::new(t.as_bytes().to_vec());
    let keys =
        vec![("username".to_owned(), word("root")), ("password".to_owned(), word("made for this test"))];
    w.m.courier.used.lock().unwrap().insert(w.object("Secret/bmc").id, keys.clone());
    let q = Request::SetSecret { namespace: "/x".into(), name: "bmc".into(), keys };
    w.core().ask(q).await.unwrap();
    sleep_ms(5_000).await;
    *w.m.controllers.world.lock().unwrap() = Some(w.m.world.clone());
    for (i, n) in w.nodes.iter().enumerate() {
        let (how, due, reads, orders) = (How::Honest, None, 0, vec![]);
        let b = Bmc { node: n.0.clone(), net: w.net.clone(), how, due, reads, orders };
        w.m.controllers.all.lock().unwrap().insert(format!("bmc{}", i + 1), b);
        let q = ClusterRequest::SetPower {
            name: format!("n{}", i + 1),
            to: Some(Box::new(control(i + 1, automatic))),
        };
        let p = &power(&w, q).await.unwrap()[i];
        assert!(p.checked > 0 && p.same && p.wrong.is_empty(), "{p:?}");
    }
    w.ready(200, "StatefulService/set").await;
    // The member leads long enough.
    sleep_ms(60_000).await;
    w
}
impl World4 {
    /// Its network is gone, and its programs run on.
    pub fn unplug(&mut self, i: usize) {
        self.cut(i);
        self.net.lock().unwrap().remove(&self.nodes[i].0.id);
    }
    pub fn plug(&mut self, i: usize) {
        self.net.lock().unwrap().insert(self.nodes[i].0.id.clone());
        self.connect(i);
    }
    fn how(&self, i: usize, how: How) {
        self.m.controllers.all.lock().unwrap().get_mut(&format!("bmc{}", i + 1)).unwrap().how = how;
    }
    fn orders(&self, i: usize) -> Vec<String> {
        self.m.controllers.all.lock().unwrap()[&format!("bmc{}", i + 1)].orders.clone()
    }
    fn machine(&self, i: usize) -> MachineRow {
        self.core().db.view().row::<MachineRow>(self.nodes[i].0.id.as_str()).unwrap()
    }
    fn said(&self, i: usize) -> String {
        self.core().db.view().row::<PowerRow>(self.nodes[i].0.id.as_str()).unwrap().said
    }
    fn question(&self) -> Option<OpRow> {
        let all = self.core().db.view().rows::<OpRow>("");
        all.into_iter().find(|o| o.step == "power-off" && o.kind == OpKind::Permit { at: None })
    }
    pub async fn sign(&self, id: &str) -> Result<Reply, Fault> {
        let Reply::Approval(b) = self.core().ask(Request::Approval { id: id.into() }).await? else {
            panic!()
        };
        let signature = kermanich_sign::sign(&b, NAMESPACE, &approver_key());
        self.core().ask(Request::Approve { content: b, signature }).await
    }
    pub async fn approver(&self) {
        let a = kermanich_proto::approval::Approver {
            name: "ann".into(),
            key: kermanich_sign::Public::from_key(&approver_key()).line(),
            namespaces: vec!["/".into()],
            hardware: false,
        };
        self.core().api.add_approver("root", a).await.unwrap();
    }
}

#[test]
fn a_lost_machine_is_switched_off_and_its_number_goes_on() {
    paused(async {
        let mut w = begin(1, 4, true).await;
        let i = w.on("StatefulService/set")[0];
        w.unplug(i);
        w.until(90, "off", || w.machine(i).word() == "off").await;
        assert_eq!(w.orders(i), ["ForceOff"]);
        w.until(60, "three again", || w.on("StatefulService/set").len() == 3).await;
        w.ready(60, "StatefulService/set").await;
        let log = w.core().db.view().activity(u64::MAX, 10_000);
        let text = format!("{log:?}");
        assert!(text.contains("a machine is switched off") && text.contains("the settings of test"));
        assert!(!text.contains("made for this test") && !text.contains("cm9vd"));

        // It stays off until somebody says so, and then it is as good as new.
        sleep_ms(600_000).await;
        assert_eq!(w.orders(i), ["ForceOff"]);
        let name = format!("n{}", i + 1);
        power(&w, ClusterRequest::SwitchOn { name, reason: "repaired".into() }).await.unwrap();
        w.connect(i);
        w.until(60, "ready", || w.machine(i).word() == "ready").await;
        assert!(w.machine(i).dead.is_none());
        w.fine();
    });
}
#[test]
fn without_a_word_a_person_has_to_sign() {
    paused(async {
        let mut w = begin(2, 4, false).await;
        w.approver().await;
        let i = w.on("StatefulService/set")[0];
        w.unplug(i);
        w.until(90, "a question", || w.question().is_some()).await;
        let q = w.question().unwrap();
        assert!(
            q.lost[0].what.contains("StatefulService/set") && q.label == format!("Machine/n{}", i + 1),
            "{q:?}"
        );
        sleep_ms(600_000).await;
        assert!(w.orders(i).is_empty() && w.on("StatefulService/set").len() == 3);

        // It comes back: the question goes away, and an old signature is good for nothing.
        w.plug(i);
        w.until(60, "no question", || w.question().is_none()).await;
        assert!(w.sign(&q.id).await.is_err());
        w.unplug(i);
        w.until(90, "a new question", || w.question().is_some()).await;
        let new = w.question().unwrap().id;
        assert_ne!(new, q.id);
        w.sign(&new).await.unwrap();
        w.until(90, "off", || w.machine(i).word() == "off").await;
        assert!(w.machine(i).why.contains("the signature of ann"), "{}", w.machine(i).why);
        w.until(60, "three again", || w.on("StatefulService/set").len() == 3).await;
        w.fine();
    });
}
/// The machine that is lost after a restore may be another one than the one that somebody has signed for.
#[test]
fn a_signature_from_before_a_restore_switches_nothing_off() {
    paused(async {
        let mut w = begin(12, 4, false).await;
        w.approver().await;
        let i = w.on("StatefulService/set")[0];
        w.unplug(i);
        w.until(90, "a question", || w.question().is_some()).await;
        w.sign(&w.question().unwrap().id).await.unwrap();
        let node = w.nodes[i].0.id.clone();
        let row = || w.core().db.view().row::<PowerRow>(node.as_str()).unwrap();
        assert!(row().cut.is_some());
        let from = kermanich_proto::cluster::BackupView::default();
        crate::backup::hold(&w.core().db, &from).await.unwrap();
        assert!(row().cut.is_none() && row().checked.is_some());
    });
}
/// An update of the system has just told machine `i` to start again.
async fn update(w: &World4, i: usize) {
    use crate::upkeep::{UpkeepRow, updates::*};
    let (db, node) = (&w.core().db, &w.nodes[i].0.id);
    let v = db.view();
    let boot = v.row::<crate::db::NodeRow>(node.as_str()).unwrap().hello.boot;
    let mut tx = db.tx("test");
    let update = Update {
        id: "u1".into(),
        step: Step::Reboot,
        since: tx.now,
        packages: vec![],
        reboot: vec!["linux-image".into()],
        boot,
        calm: None,
    };
    tx.put(UpkeepRow { update: Some(update), ..UpkeepRow::of(&v, node) });
    db.commit(tx).await.unwrap();
}
const CARE: &str = "---\nkind: Upkeep\nname: machines\nspec:\n  updates:\n    watch: 2m\n";
/// Its programs could not leave it, or came back: usually a machine is empty before it starts again.
#[test]
fn a_restart_for_an_update_gets_its_time() {
    paused(async {
        let mut w = begin_with(20, 7, true, CARE).await;
        let on = w.on("StatefulService/set");
        let (slow, lost) = (on[0], on[1]);
        update(&w, slow).await;
        w.unplug(slow);
        w.until(90, "lost", || w.machine(slow).word() == "lost").await;
        w.until(60, "a question", || w.question().is_some()).await;
        let q = w.question().unwrap();
        assert!(q.lost[0].what.contains("starts again for updates of the system"), "{q:?}");
        assert_eq!(q.label, format!("Machine/n{}", slow + 1));

        // Another one is lost meanwhile, without any update. It gets no more time than ever.
        w.unplug(lost);
        w.until(120, "the other one is off", || w.machine(lost).word() == "off").await;
        assert_eq!(w.orders(lost), ["ForceOff"]);
        w.plug(lost);

        sleep_ms(8 * 60_000).await;
        assert_eq!((w.orders(slow).len(), w.machine(slow).word()), (0, "lost"));
        assert!(w.on("StatefulService/set").contains(&slow), "nothing goes on elsewhere without a proof");
        w.power_on(slow);
        w.until(60, "it is back", || w.machine(slow).word() == "ready").await;
        w.until(60, "no question", || w.question().is_none()).await;
        sleep_ms(20 * 60_000).await;
        assert!(w.orders(slow).is_empty());
        w.fine();
    });
}
#[test]
fn a_restart_that_never_ends() {
    paused(async {
        let mut w = begin_with(21, 5, true, CARE).await;
        let i = w.on("StatefulService/set")[0];
        let begun = w.m.world.now();
        update(&w, i).await;
        w.unplug(i);
        w.until(1_200, "off", || w.machine(i).word() == "off").await;
        let took = w.m.world.now() - begun;
        assert!((15 * 60_000..17 * 60_000).contains(&took), "{took}");
        assert_eq!(w.orders(i), ["ForceOff"]);
        assert!(w.question().is_none(), "nobody has to sign any more");
        w.until(60, "three again", || w.on("StatefulService/set").len() == 3).await;
        w.fine();
    });
}
#[test]
fn a_person_need_not_wait_for_a_restart() {
    paused(async {
        let mut w = begin_with(22, 5, true, CARE).await;
        w.approver().await;
        let i = w.on("StatefulService/set")[0];
        let begun = w.m.world.now();
        update(&w, i).await;
        w.unplug(i);
        w.until(120, "a question", || w.question().is_some()).await;
        w.sign(&w.question().unwrap().id).await.unwrap();
        w.until(90, "off", || w.machine(i).word() == "off").await;
        assert!(w.m.world.now() - begun < 6 * 60_000);
        assert!(w.machine(i).why.contains("the signature of ann"), "{}", w.machine(i).why);
        w.fine();
    });
}
#[test]
fn what_nobody_waits_for_is_left_alone() {
    paused(async {
        let mut w = begin(3, 4, true).await;
        // Copies with a disk of the machine gain nothing from it, and others move without a proof.
        w.apply(
            &("---\nkind: Secret\nname: bmc\nspec: {source: {import: {keys: [username, password]}}}\n"
                .to_owned()
                + &program("Service", "web", "web", "  copies: 4\n")
                + &program(
                    "StatefulService",
                    "db",
                    "db",
                    "  copies: 3\n  volumes: {data: {size: 1Gi, mount: /data}}\n",
                )),
        )
        .await;
        w.approver().await;
        // One of two objects is much, so it runs until somebody signs.
        sleep_ms(120_000).await;
        assert!(!w.on("StatefulService/set").is_empty());
        let ops = w.core().db.view().rows::<OpRow>("");
        for op in ops.into_iter().filter(|o| o.kind == OpKind::Permit { at: None }) {
            w.core().approve(&op.id).await.unwrap();
        }
        w.until(300, "the set is gone", || w.on("StatefulService/set").is_empty()).await;
        w.ready(200, "StatefulService/db").await;
        w.ready(200, "Service/web").await;
        let i = w.on("StatefulService/db")[0];
        w.unplug(i);
        w.until(90, "lost", || w.state(i) == NodeState::Lost).await;
        sleep_ms(300_000).await;
        assert!(w.orders(i).is_empty() && w.question().is_none());
        assert_eq!(w.machine(i).word(), "lost");
    });
}
#[test]
fn the_brake_and_the_members() {
    paused(async {
        // Two of five went silent within two minutes.
        let mut w = begin(4, 5, true).await;
        let on = w.on("StatefulService/set");
        w.unplug(on[0]);
        w.until(60, "lost", || w.state(on[0]) == NodeState::Lost).await;
        w.unplug(on[1]);
        w.how(on[0], How::Deaf);
        sleep_ms(600_000).await;
        assert!(w.said(on[0]).contains("2 of 5 machines are silent"), "{}", w.said(on[0]));
        let before = w.orders(on[0]).len();
        w.how(on[0], How::Honest);
        sleep_ms(300_000).await;
        assert_eq!(w.orders(on[0]).len(), before);
        assert!(w.orders(on[1]).is_empty());
        w.plug(on[1]);
        w.until(200, "off", || w.machine(on[0]).word() == "off").await;
        w.fine();

        // A member of the core is never switched off without a signature, and neither is what may be one.
        for members in [vec![Member { name: String::new(), address: None }], vec![]] {
            let mut w = begin(5, 4, true).await;
            let i = w.on("StatefulService/set")[0];
            let named = members.into_iter().map(|m| Member { name: format!("n{}", i + 1), ..m }).collect();
            *w.m.controllers.members.lock().unwrap() = Some(named);
            w.unplug(i);
            w.until(90, "a question", || w.question().is_some()).await;
            assert!(w.question().unwrap().lost[0].what.contains("member of the core"));
            sleep_ms(300_000).await;
            assert!(w.orders(i).is_empty());
        }
        // And never the machine of the one that would give the order.
        let mut w = begin(6, 4, true).await;
        let i = w.on("StatefulService/set")[0];
        *w.m.controllers.boot.lock().unwrap() = "b".into();
        w.unplug(i);
        w.until(90, "lost", || w.state(i) == NodeState::Lost).await;
        sleep_ms(300_000).await;
        assert!(w.orders(i).is_empty() && w.question().is_none());
        assert!(w.said(i).contains("runs on it"), "{}", w.said(i));
    });
}
/// Each of them for ten minutes: nothing may be believed, and nothing may start twice.
#[test]
fn controllers_that_do_not_do_what_they_say() {
    paused(async {
        for (seed, how) in [How::Silent, How::Deaf, How::Lost, How::Flips, How::Other].into_iter().enumerate()
        {
            let mut w = begin(20 + seed as u64, 4, true).await;
            let i = w.on("StatefulService/set")[0];
            w.how(i, how);
            w.unplug(i);
            w.until(90, "lost", || w.state(i) == NodeState::Lost).await;
            sleep_ms(600_000).await;
            assert!(w.machine(i).dead.is_none(), "{how:?}: {:?}", w.machine(i));
            // An order that is due goes out again, and rarely.
            let n = w.orders(i).len();
            match how {
                How::Deaf => assert!((3..=5).contains(&n), "{n}"),
                How::Flips => assert!(w.orders(i).iter().all(|o| o == "ForceOff")),
                _ => assert_eq!(n, 0, "{how:?}"),
            }
            assert!(!w.said(i).is_empty());
            w.how(i, How::Honest);
            w.until(400, "off in the end", || w.machine(i).word() == "off").await;
            w.until(60, "three again", || w.on("StatefulService/set").len() == 3).await;
            w.fine();
        }
        // The order has an error or no answer at all, and works. Only what is read counts.
        for (seed, how) in [How::Late, How::Upset].into_iter().enumerate() {
            let mut w = begin(30 + seed as u64, 4, true).await;
            let i = w.on("StatefulService/set")[0];
            w.how(i, how);
            w.unplug(i);
            w.until(200, "off", || w.machine(i).word() == "off").await;
            assert_eq!(w.orders(i).len(), 1, "{:?}", w.orders(i));
            w.until(60, "three again", || w.on("StatefulService/set").len() == 3).await;
            w.fine();
        }
    });
}
/// Nobody can see through a controller that says `Off` for a machine that runs. So the machine gets nothing
/// when it comes back in the same boot, and people are told.
#[test]
fn a_machine_that_was_not_off_is_barred() {
    paused(async {
        let mut w = begin(7, 4, true).await;
        let i = w.on("StatefulService/set")[0];
        w.how(i, How::Liar);
        w.unplug(i);
        w.until(90, "taken for off", || w.machine(i).word() == "off").await;
        w.until(60, "somewhere else", || w.on("StatefulService/set").len() == 4).await;
        w.plug(i);
        w.until(60, "barred", || w.machine(i).word() == "barred").await;
        w.until(60, "it stopped its copy", || !w.on("StatefulService/set").contains(&i)).await;
        w.apply(
            &("---\nkind: Secret\nname: bmc\nspec: {source: {import: {keys: [username, password]}}}\n"
                .to_owned()
                + &program("StatefulService", "set", "db", SET)
                + &program("Service", "web", "web", "  copies: 4\n")),
        )
        .await;
        w.ready(200, "Service/web").await;
        assert!(!w.on("Service/web").contains(&i));
        let l = w.ask(ClusterRequest::Nodes).await.unwrap();
        assert_eq!(l[i].state, "barred");
        // Started again, it is like any other.
        w.power_off(i);
        sleep_ms(3_000).await;
        w.power_on(i);
        w.until(90, "ready", || w.machine(i).word() == "ready").await;
        assert!(w.machine(i).dead.is_none());
    });
}
/// The core dies at any moment of it, also between the note and the order.
#[test]
fn a_core_that_dies_while_it_switches_off() {
    paused(async {
        for seed in 0..12u64 {
            let mut w = begin(100 + seed, 4, true).await;
            let i = w.on("StatefulService/set")[0];
            w.unplug(i);
            w.how(i, if seed % 2 == 0 { How::Late } else { How::Honest });
            w.until(90, "lost", || w.state(i) == NodeState::Lost).await;
            sleep_ms(seed * 1_300).await;
            w.start();
            // The machine is still unplugged.
            w.nodes[i].2 = JoinSet::new();
            w.until(400, "off", || w.machine(i).word() == "off").await;
            w.until(60, "three again", || w.on("StatefulService/set").len() == 3).await;
            assert!(w.orders(i).len() <= 2, "{:?}", w.orders(i));
            w.fine();
        }
    });
}
/// The controller changes its mind at any time, and the network comes and goes. Whatever happens, no number
/// runs twice, and no machine that is heard is switched off.
#[test]
fn whatever_the_controller_does_no_number_runs_twice() {
    paused(async {
        let seeds: u64 = std::env::var("SEEDS").ok().and_then(|s| s.parse().ok()).unwrap_or(6);
        for seed in 0..seeds {
            let mut w = begin(1_000 + seed, 4, true).await;
            let mut dice = fastrand::Rng::with_seed(seed);
            let i = w.on("StatefulService/set")[0];
            let all = [How::Honest, How::Silent, How::Late, How::Deaf, How::Lost, How::Upset, How::Other];
            let mut plugged = true;
            for _ in 0..12 {
                w.how(i, all[dice.usize(..all.len())]);
                if dice.u8(..3) == 0 {
                    plugged = !plugged;
                    if plugged { w.plug(i) } else { w.unplug(i) }
                }
                let ready = w.machine(i).state == NodeState::Ready;
                let before = w.orders(i).len();
                sleep_ms(dice.u64(1_000..70_000)).await;
                if ready && plugged && w.machine(i).state == NodeState::Ready {
                    assert_eq!(w.orders(i).len(), before, "seed {seed}");
                }
            }
            w.how(i, How::Honest);
            if plugged {
                w.unplug(i);
            }
            if w.nodes[i].0.see(|s| !s.off) {
                w.until(1_000, "off", || w.machine(i).word() == "off").await;
            }
            w.until(1_000, "three again", || w.on("StatefulService/set").len() == 3).await;
            w.fine();
        }
    });
}
#[test]
fn settings_that_cannot_be_right() {
    paused(async {
        let w = begin(8, 3, false).await;
        let set = async |n: usize, to: PowerControl| {
            power(&w, ClusterRequest::SetPower { name: format!("n{n}"), to: Some(Box::new(to)) }).await
        };
        // The controller of another machine: by address, and by what it says.
        assert_eq!(set(1, control(2, true)).await.unwrap_err().code, "SameController");
        w.how(0, How::Other);
        let p = &set(1, control(1, true)).await.unwrap()[0];
        assert!(p.checked == 0 && p.wrong.contains("another machine"), "{p:?}");
        w.how(0, How::Silent);
        let p = &set(1, control(1, true)).await.unwrap()[0];
        assert!(p.checked == 0 && p.wrong.contains("no answer"), "{p:?}");
        // Later it is found by itself.
        w.how(0, How::Honest);
        sleep_ms(120_000).await;
        assert!(power(&w, ClusterRequest::Power).await.unwrap()[0].checked > 0);
        let no = PowerControl { secret: ("/x".into(), "Secret/other".into()), ..control(1, true) };
        assert_eq!(set(1, no).await.unwrap_err().code, "NotFound");
        // A machine that runs is not switched on, and nobody may do that without the right.
        let on = |name: &str| ClusterRequest::SwitchOn { name: name.into(), reason: "x".into() };
        assert_eq!(power(&w, on("n1")).await.unwrap_err().code, "NotSwitched");
        let (tx, _rx) = mpsc::channel(16);
        let all = [ClusterRequest::Power, on("n1"), ClusterRequest::SetPower { name: "n1".into(), to: None }];
        let role = kermanich_proto::cluster::Role::Viewer;
        let grant = ClusterRequest::Grant { person: "bob".into(), namespace: "/".into(), role };
        w.core().api.answer("root", Request::Cluster(grant), &tx).await.unwrap();
        let mut got = vec![];
        for q in all {
            got.push(w.core().api.answer("bob", Request::Cluster(q), &tx).await.err().map(|f| f.code));
        }
        assert_eq!(got, [None, Some("NotAllowed".into()), Some("NotAllowed".into())]);
        let none = Request::Cluster(ClusterRequest::SetPower { name: "n1".into(), to: None });
        let Reply::Cluster(ClusterReply::Power(p)) = w.core().api.answer("root", none, &tx).await.unwrap()
        else {
            panic!()
        };
        assert!(p[0].is.is_none());
    });
}
