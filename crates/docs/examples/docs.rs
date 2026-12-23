//! `cargo run -p kermanich-docs --example docs -- build <out> <version>`
//! `… -- run <page.md> --via '<command>' m1=<machine>… <blank>=<value>…`
use kermanich_docs::{
    check, folder,
    run::{Machines, run},
    site::Site,
};
use std::{collections::BTreeMap, path::Path, process::ExitCode};

fn main() -> ExitCode {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let a: Vec<&str> = a.iter().map(String::as_str).collect();
    let site = match Site::load(&folder()) {
        Ok(s) => s,
        Err(l) => {
            eprintln!("{}", l.join("\n"));
            return ExitCode::FAILURE;
        }
    };
    match a.as_slice() {
        ["build", out, version] => build(&site, Path::new(out), version),
        ["run", page, "--via", via, rest @ ..] => guide(&site, page, via, rest),
        _ => {
            eprintln!("docs build <out> <version> | docs run <page.md> --via <command> <name>=<value>…");
            ExitCode::FAILURE
        }
    }
}
fn build(site: &Site, out: &Path, version: &str) -> ExitCode {
    let bad = check::all(site);
    if !bad.is_empty() {
        eprintln!("{}", bad.join("\n"));
        return ExitCode::FAILURE;
    }
    // Every folder that is there is a version. The newest release first, then `next`.
    let there = std::fs::read_dir(out).into_iter().flatten().flatten().filter(|e| e.path().is_dir());
    let mut all: Vec<String> = there.map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    all.push(version.into());
    let number = |v: &String| v.split('.').map(|n| n.parse::<u32>().ok()).collect::<Option<Vec<_>>>();
    all.sort_by_key(|v| std::cmp::Reverse(number(v)));
    all.dedup();
    if let Err(e) = site.write(out, version, &all) {
        eprintln!("{e}");
        return ExitCode::FAILURE;
    }
    println!("{} pages in {}", site.pages.len(), out.join(version).display());
    ExitCode::SUCCESS
}
/// Writes what happened into `runs.json` when all went well, so that the page can say so.
fn guide(site: &Site, page: &str, via: &str, rest: &[&str]) -> ExitCode {
    let Some(p) = site.pages.get(page) else {
        eprintln!("there is no page {page}");
        return ExitCode::FAILURE;
    };
    let given: BTreeMap<String, String> =
        rest.iter().filter_map(|x| x.split_once('=')).map(|(k, v)| (k.into(), v.into())).collect();
    let missing: Vec<&String> = p.given.iter().filter(|g| !given.contains_key(*g)).collect();
    if !missing.is_empty() {
        eprintln!("say what these are: {missing:?}");
        return ExitCode::FAILURE;
    }
    let m = Machines { via: via.into(), names: given.clone() };
    let r = run(p, &m, given, &mut |t| println!("{t}"));
    println!("{page}: {} of {} steps, {} s", r.good, p.steps.len(), r.seconds);
    if !r.bad.is_empty() {
        return ExitCode::FAILURE;
    }
    let file = folder().join("runs.json");
    let text = std::fs::read_to_string(&file).unwrap_or_default();
    let mut all: serde_json::Value = serde_json::from_str(&text).unwrap_or(serde_json::json!({}));
    let day = jiff::Zoned::now().date().to_string();
    let on = std::env::var("KERM_DOCS_ON").unwrap_or("Debian 13".into());
    all[page] = serde_json::json!({"hash": p.steps_hash(), "day": day, "on": on, "seconds": r.seconds});
    if let Err(e) = std::fs::write(&file, format!("{all:#}\n")) {
        eprintln!("{}: {e}", file.display());
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
