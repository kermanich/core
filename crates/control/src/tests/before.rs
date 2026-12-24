//! Rows that cores of earlier releases have written.
#![allow(unused_imports)]
use crate::{
    alerts, backup, builtin, capture, ci, cloud, db, db::Row, histories, issuer, limits, nodes, outside,
    past, patch, people, pool, power, promote, proof, pulls, rollout, runs, scale, signin, storage, upkeep,
};
use kermanich_model::Object;
use kermanich_proto::{client::AuditEntry, node::Assignment, sample};
use serde::{Serialize, de::DeserializeOwned};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeSet,
    path::{Path, PathBuf},
};

/// Of the first release.
macro_rules! each_first_row {
    ($f:ident, $at:expr) => {{
        $f::<db::Work>($at, "work");
        $f::<db::Intent>($at, "intents");
        $f::<db::OpRow>($at, "operations");
        $f::<db::DoneRow>($at, "operations-done");
        $f::<pulls::PullRow>($at, "pulls");
        $f::<pulls::KeptRow>($at, "github");
        $f::<db::ApproverRow>($at, "approvers");
        $f::<db::UsedRow>($at, "used-signatures");
        $f::<db::StrayRow>($at, "strays");
        $f::<db::TimerRow>($at, "timers");
        $f::<db::NamespaceRow>($at, "namespaces");
        $f::<db::SourceRow>($at, "sources");
        $f::<db::DetachedRow>($at, "detached");
        $f::<db::DeleteRow>($at, "deletes");
        $f::<db::NodeRow>($at, "nodes");
        $f::<db::CopyRow>($at, "copies");
        $f::<db::VolumeRow>($at, "volumes");
        $f::<db::RunRow>($at, "runs");
        $f::<rollout::RolloutRow>($at, "rollouts");
        $f::<runs::WorkflowRow>($at, "workflow-runs");
        $f::<db::ExchangeRow>($at, "exchange");
        $f::<db::WatchRow>($at, "watches");
        $f::<db::PromotedRow>($at, "promoted");
        $f::<scale::ScaleRow>($at, "scales");
        $f::<nodes::MachineRow>($at, "machines");
        $f::<nodes::TokenRow>($at, "tokens");
        $f::<people::GrantRow>($at, "grants");
        $f::<people::KeyRow>($at, "keys");
        $f::<cloud::drift::DriftRow>($at, "drift");
        $f::<cloud::AccountRow>($at, "accounts");
        $f::<cloud::sweep::OutsideRow>($at, "outside");
    }};
}
/// Every table of rows (`every_table_is_here`). `compat/run.sh` leaves out the lines that an older release does not have.
macro_rules! each_row {
    ($f:ident, $at:expr) => {{
        each_first_row!($f, $at);
        $f::<db::FilesRow>($at, "member-files");
        $f::<alerts::AlertRow>($at, "alerts");
        $f::<alerts::ReceiverRow>($at, "receivers");
        $f::<alerts::QuietRow>($at, "quiet");
        $f::<backup::BackupRow>($at, "backups");
        $f::<backup::HoldRow>($at, "restored");
        $f::<builtin::certificate::CertificateRow>($at, "certificates");
        $f::<builtin::certificate::OrdersRow>($at, "orders");
        $f::<builtin::own::AuthorityRow>($at, "authorities");
        $f::<builtin::own::PageRow>($at, "pages");
        $f::<builtin::aws::group::GoneMachineRow>($at, "gone-machines");
        $f::<capture::ClosedRow>($at, "closed");
        $f::<capture::CaptureRow>($at, "captures");
        $f::<ci::RuleRow>($at, "ci-rules");
        $f::<ci::JobRow>($at, "ci-jobs");
        $f::<cloud::sweep::SweptRow>($at, "swept");
        $f::<histories::HistoryRow>($at, "histories");
        $f::<issuer::IssuerRow>($at, "issuer");
        $f::<limits::LimitRow>($at, "limits");
        $f::<outside::ShareRow>($at, "shares");
        $f::<past::PastRow>($at, "past-databases");
        $f::<patch::PatchRow>($at, "patches");
        $f::<pool::EnvRow>($at, "environments");
        $f::<pool::PoolRow>($at, "test-pools");
        $f::<pool::TakerRow>($at, "takers");
        $f::<power::PowerRow>($at, "power");
        $f::<promote::EndedRow>($at, "ended");
        $f::<proof::InstanceRow>($at, "joined-instances");
        $f::<signin::ProviderRow>($at, "sign-in");
        $f::<signin::PersonRow>($at, "signed-in-people");
        $f::<signin::SessionRow>($at, "sessions");
        $f::<storage::CephRow>($at, "ceph");
        $f::<upkeep::UpkeepRow>($at, "upkeep");
        $f::<upkeep::power::DownRow>($at, "upkeep-down");
        $f::<upkeep::updates::RunRow>($at, "upkeep-run");
    }};
}
fn samples() -> PathBuf {
    std::env::var_os("SAMPLES").expect("SAMPLES=<folder>").into()
}

#[test]
fn rows_of_release_1_are_readable() {
    fn check<T: DeserializeOwned + Serialize>(from: &Path, name: &str) {
        let (good, bad) = sample::read::<T>(from, name);
        assert!(bad.is_empty(), "{}", bad.join("\n"));
        assert!(good > 0, "there is no example of {name} in {}", from.display());
    }
    let from = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../compat/release-1/rows");
    each_first_row!(check, &from);
}
/// What is new since has no example there, but every example has to be read by somebody.
#[test]
fn rows_of_published_states_are_readable() {
    type Seen = RefCell<BTreeSet<String>>;
    fn check<T: DeserializeOwned + Serialize>((from, seen): &(&Path, Seen), name: &str) {
        let (good, bad) = sample::read::<T>(from, name);
        assert!(bad.is_empty(), "{}", bad.join("\n"));
        seen.borrow_mut().extend((good > 0).then(|| name.to_owned()));
    }
    for format in [2, 3] {
        let from = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../../compat/release-{format}/rows"));
        let all = (&*from, Seen::default());
        each_row!(check, &all);
        let files = std::fs::read_dir(&from).unwrap().map(|f| f.unwrap().file_name().into_string().unwrap());
        let there: BTreeSet<String> = files.map(|f| f.split('.').next().unwrap().to_owned()).collect();
        assert_eq!(there, all.1.into_inner());
        assert!(there.len() > 40, "{there:?}");
    }
}
#[test]
#[ignore = "writes files for other versions, see compat/README.md"]
fn write_rows() {
    use sample::write;
    each_row!(write, &samples());
}
/// Says what of `SAMPLES` this version does not understand.
#[test]
#[ignore = "needs files"]
fn read_rows() {
    fn say<T: DeserializeOwned + Serialize>(from: &Path, name: &str) {
        let (good, bad) = sample::read::<T>(from, name);
        println!("{name}: {good} readable");
        bad.iter().for_each(|b| println!("  NOT {b}"));
    }
    each_row!(say, &samples());
}

/// What stands in the store beside the rows, and the indexes. `compat/run.sh` leaves out what an older release does not
/// have.
const OTHERS: &[&str] = &[
    "addresses",
    "audit_of",
    "by_kind",
    "by_name",
    "by_owner",
    "by_target",
    "copy_of",
    "limit_use",
    "meta",
    "operations_of",
    "owned_by",
    "room",
    "run_keys",
    "used_by",
];
/// What lies beside an object (`Tx::keep`) and has no row of its own.
macro_rules! each_beside {
    ($f:ident, $at:expr) => {{
        $f::<capture::Kept>($at, "blobs");
    }};
}
/// Everything that a test writes stands in this list. Otherwise the next programs would take it for new, and refuse it
/// until somebody has finished the upgrade.
pub fn is_listed(table: &str, words: &BTreeSet<String>) {
    static ALL: std::sync::LazyLock<BTreeSet<String>> = std::sync::LazyLock::new(self::words);
    let missing: Vec<&String> = words.iter().filter(|w| !ALL.contains(&format!("{table} {w}"))).collect();
    assert!(
        ALL.contains(&format!("{table} *")) && missing.is_empty(),
        "add its type to the lists in tests/before.rs: {table} {missing:?}"
    );
}
/// The words of this program's own rows, for the list of the programs after it: `SAMPLES/rows.txt`. `Type.field` stands
/// there too, for `every_new_field_was_thought_about`.
pub fn words() -> BTreeSet<String> {
    let all = RefCell::new(BTreeSet::new());
    let add = |table: &str, words: BTreeSet<String>| {
        let mut all = all.borrow_mut();
        all.insert(format!("{table} *"));
        all.extend(words.into_iter().map(|w| format!("{table} {w}")));
    };
    fn row<T: Row + DeserializeOwned>(add: &dyn Fn(&str, BTreeSet<String>), _: &str) {
        add(T::TABLE, sample::words::<T>());
    }
    each_row!(row, &add);
    fn beside<T: DeserializeOwned>(add: &dyn Fn(&str, BTreeSet<String>), table: &str) {
        add(table, sample::words::<T>());
    }
    each_beside!(beside, &add);
    add("objects", sample::words::<Object>());
    // Pods as they were for each version.
    add("blobs", sample::words::<Assignment>());
    add("audit", sample::words::<AuditEntry>());
    OTHERS.iter().for_each(|t| add(t, BTreeSet::new()));
    all.into_inner()
}
#[test]
#[ignore = "writes a file for later versions, see compat/README.md"]
fn write_words() {
    let text: Vec<String> = words().into_iter().collect();
    std::fs::create_dir_all(samples()).unwrap();
    std::fs::write(samples().join("rows.txt"), text.join("\n") + "\n").unwrap();
}
/// Reads what a newer core has really written while this release could come back (`KERM_TEST_WRITTEN`). An unreadable
/// row ends a core, so one is enough to fail.
#[test]
#[ignore = "needs files"]
fn read_written() {
    fn row<T: Row + DeserializeOwned>((n, bad): &(Cell<usize>, RefCell<Vec<String>>), _: &str) {
        for f in std::fs::read_dir(samples().join(T::TABLE)).into_iter().flatten() {
            let f = f.unwrap().path();
            n.set(n.get() + 1);
            if let Err(e) = kermanich_proto::wire::decode::<T>(&std::fs::read(&f).unwrap()) {
                bad.borrow_mut().push(format!("{}: {e}", f.display()));
            }
        }
    }
    let seen = (Cell::new(0), RefCell::new(vec![]));
    each_row!(row, &seen);
    // The spec is plain data in a row, and the engines read it in their own words.
    for f in std::fs::read_dir(samples().join("objects")).unwrap() {
        let o: Object = kermanich_proto::wire::decode(&std::fs::read(f.unwrap().path()).unwrap()).unwrap();
        let Some(d) = kermanich_types::all().get(&o.kind) else { continue };
        let mut bad: Vec<String> = d.check(&o.spec).err().iter().map(|e| format!("{e:?}")).collect();
        if o.spec.get("pod").is_some() {
            bad.extend(kermanich_types::pod::read(&o.spec).err().iter().map(|e| format!("{e:?}")));
        }
        seen.1.borrow_mut().extend(bad.iter().map(|e| format!("{}: {e}", o.label())));
    }
    let known = words();
    for t in std::fs::read_dir(samples()).unwrap() {
        let t = t.unwrap().file_name().into_string().unwrap();
        if !known.contains(&format!("{t} *")) {
            seen.1.borrow_mut().push(format!("the table {t} is unknown"));
        }
    }
    println!("{} different rows", seen.0.get());
    assert!(seen.0.get() > 100, "too few to say anything");
    assert!(seen.1.borrow().is_empty(), "{}", seen.1.borrow().join("\n"));
}
