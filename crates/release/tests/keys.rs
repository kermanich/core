//! A program that is released must never trust a key for tests. The compiler refuses it, and this asks the compiler.
use kermanich_proto::version::NAME;
use std::{path::Path, process::Command};

fn compiles(more: &[&str], env: &[(&str, &str)]) -> Result<(), String> {
    let mut c = Command::new(env!("CARGO"));
    c.args(["check", "--quiet", "--offline", "--lib"]).args(more);
    c.current_dir(env!("CARGO_MANIFEST_DIR"));
    // Its own folder: the one of the tests is locked while they run.
    c.env("CARGO_TARGET_DIR", Path::new(env!("CARGO_TARGET_TMPDIR")).join("keys"));
    c.env_remove("KERMANICH_RELEASED").env_remove("KERMANICH_TEST_KEYS").envs(env.iter().copied());
    let o = c.output().unwrap();
    if o.status.success() { Ok(()) } else { Err(String::from_utf8_lossy(&o.stderr).into_owned()) }
}

#[test]
fn no_release_can_trust_a_key_for_tests() {
    let (released, keys) = (("KERMANICH_RELEASED", NAME), ("KERMANICH_TEST_KEYS", "main ssh-ed25519 AAAA"));
    compiles(&["--release"], &[released]).unwrap();
    compiles(&["--release"], &[keys]).unwrap();
    let e = compiles(&["--release"], &[released, keys]).unwrap_err();
    assert!(e.contains("a release has no keys for tests"), "{e}");
    // A debug build takes such keys from whoever starts it.
    let e = compiles(&[], &[released]).unwrap_err();
    assert!(e.contains("a release is no debug build"), "{e}");
    let e = compiles(&["--release"], &[("KERMANICH_RELEASED", "9.9.9")]).unwrap_err();
    assert!(e.contains("KERMANICH_RELEASED is not NAME"), "{e}");
}
