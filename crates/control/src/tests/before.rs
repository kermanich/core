//! Rows that cores of earlier releases have written.
use crate::{cloud, db, nodes, people, pulls, rollout, runs, scale};
use kermanich_proto::sample;
use serde::{Serialize, de::DeserializeOwned};
use std::path::{Path, PathBuf};

macro_rules! each_row {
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
    each_row!(check, &from);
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
