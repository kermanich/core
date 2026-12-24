//! `kermanich dev` on a Mac, as far as that goes without starting a VM: the program signs a copy of itself, and macOS
//! accepts the description of the VM from this copy.
#![cfg(target_os = "macos")]
use std::{
    fs::{self, File},
    process::{Command, Output},
};

#[test]
fn macos_accepts_the_vm() {
    let f = std::env::temp_dir().join(format!("kermanich-mac-{}", std::process::id()));
    let _ = fs::remove_dir_all(&f);
    fs::create_dir_all(&f).unwrap();
    fs::write(f.join("dev.json"), r#"{"installation":"dev","cpus":2,"memory":3221225472}"#).unwrap();
    fs::write(f.join("word"), "w".repeat(64)).unwrap();
    for disk in ["system", "cache", "parcel", "seed"] {
        // Without content, so they take nothing.
        File::create(f.join(format!("{disk}.raw"))).unwrap().set_len(64 << 20).unwrap();
    }
    let own = env!("CARGO_BIN_EXE_kermanich");
    let before = fs::read(own).unwrap();
    let ask = || Command::new(own).args(["__machine", "--check"]).env("KERMANICH_DEV_FOLDER", &f).output();
    let text =
        |o: &Output| format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    let o = ask().unwrap();
    if text(&o).contains("cannot run a VM") {
        eprintln!("not tested: this Mac is a VM itself");
        return;
    }
    assert!(o.status.success() && text(&o).contains("macOS accepts the VM"), "{}", text(&o));
    // Without this it would keep its memory for ever, and nobody would notice.
    let old = text(&o).contains("only macOS 14");
    assert!(old || text(&o).contains("It can sleep"), "{}", text(&o));
    // Its address and its identity stay the same, or the network and a saved state would not fit.
    let id = fs::read(f.join("machine.id")).unwrap();
    assert!(ask().unwrap().status.success());
    assert_eq!(fs::read(f.join("machine.id")).unwrap(), id);
    // The program that somebody installed is not touched.
    assert!(fs::read(own).unwrap() == before);
    let _ = fs::remove_dir_all(f);
}
