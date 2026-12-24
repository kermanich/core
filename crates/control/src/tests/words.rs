//! What a store may hold while programs from before can come back (`crate::words`).
use super::before;
use crate::words::{rows, specs};
use kermanich_types::words::{self, PLACE};
use std::{collections::BTreeSet, path::Path};

fn src() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src")
}
/// A row that is not in the list would hold words that nobody checks.
#[test]
fn every_table_is_here() {
    let mut files = vec![src()];
    let mut have = BTreeSet::new();
    while let Some(f) = files.pop() {
        if f.is_dir() {
            let all = std::fs::read_dir(f).unwrap().map(|f| f.unwrap().path());
            files.extend(all.filter(|f| !f.ends_with("tests")));
            continue;
        }
        for l in std::fs::read_to_string(&f).unwrap().lines().map(str::trim) {
            let row = l.strip_prefix("impl ").and_then(|l| l.split_once("Row for ")).map(|x| x.1);
            let row = row.and_then(|l| l.strip_suffix(" {"));
            let row = row.or_else(|| l.strip_prefix("row!(")?.split(',').next());
            // In `rows!` of a module.
            let row = row.or_else(|| l.split_once(", \"").map(|x| x.0).filter(|r| r.ends_with("Row")));
            have.extend(
                row.filter(|r| !r.starts_with('$')).map(|r| r.rsplit("::").next().unwrap().to_owned()),
            );
        }
    }
    let list = std::fs::read_to_string(src().join("tests/before.rs")).unwrap();
    let missing: Vec<_> = have.iter().filter(|r| !list.contains(&format!("::{r}>("))).collect();
    assert!(have.len() > 50, "{have:?}");
    assert!(missing.is_empty(), "add to each_row! in tests/before.rs: {missing:?}");
}

/// New since the last published state. The core refuses to write them below `FORMAT`, and that only helps if the
/// published programs do not read `FORMAT` already.
#[test]
fn a_new_word_needs_a_new_format() {
    rows().check(before::words().iter().filter(|w| !is_field(w)));
    let specs_now: Vec<_> = words::all().into_iter().map(|w| format!("{PLACE} {w}")).collect();
    specs().check(&specs_now);
}
/// Whoever writes `FORMAT` means "this is new", and with the next format it takes away from people what they have, until
/// their upgrade is finished. A feature compares with the number that it came with.
#[test]
fn nothing_waits_for_a_format_that_it_did_not_come_with() {
    let mut files = vec![src()];
    let mut read = 0;
    while let Some(f) = files.pop() {
        if f.is_dir() {
            let all = std::fs::read_dir(f).unwrap().map(|f| f.unwrap().path());
            files.extend(all.filter(|f| !f.ends_with("tests")));
            continue;
        }
        // It compares words with their lists, and programs with this one.
        if f.extension().is_none_or(|e| e != "rs") || f.ends_with("words.rs") {
            continue;
        }
        read += 1;
        for l in std::fs::read_to_string(&f).unwrap().lines() {
            let l = l.replace("kermanich_proto::", "").replace("version::", "");
            let after = |op: &str| l.split_once(&format!("{op} FORMAT")).map(|x| x.1.to_owned());
            let compares = ["<", ">=", "==", "!=", ">"].iter().find_map(|op| after(op));
            // `FORMAT.2` is another one, and `sorts` are only there in tests, for the newest format.
            let fine = compares.is_none_or(|rest| rest.starts_with('.')) || l.contains("tx.sorts");
            assert!(fine, "{}: write the number that this came with: {}", f.display(), l.trim());
        }
    }
    assert!(read > 50, "{read}");
}
fn is_field(w: &str) -> bool {
    w.contains('.')
}

/// Published programs pass over a field that they do not know, and it is gone when they write the row again. Nobody can
/// refuse that at the store, so each one needs a reason why it does no harm: `compat/fields.txt`.
#[test]
fn every_new_field_was_thought_about() {
    let now = before::words();
    let known: BTreeSet<&str> = rows().all().map(|x| x.0).collect();
    // A type that is new as a whole stands in a new table or behind a new word.
    let owner = |w: &str| w.rsplit_once('.').unwrap().0.to_owned() + ".";
    let owners: BTreeSet<String> = known.iter().filter(|w| is_field(w)).map(|w| owner(w)).collect();
    let text = std::fs::read_to_string(src().join("../../../compat/fields.txt")).unwrap();
    let thought: BTreeSet<&str> =
        text.lines().filter(|l| !l.starts_with('#')).filter_map(|l| Some(l.split_once(": ")?.0)).collect();
    let new: Vec<&String> = rows().missing(now.iter().filter(|w| is_field(w) && owners.contains(&owner(w))));
    // The same type stands in several tables.
    let name = |w: &str| w.split_once(' ').unwrap().1.to_owned();
    let missing: BTreeSet<String> = new.iter().map(|w| name(w)).filter(|w| !thought.contains(&**w)).collect();
    assert!(
        missing.is_empty(),
        "what happens when an older core drops them? Say it in compat/fields.txt: {missing:#?}"
    );
}
