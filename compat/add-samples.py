"""Lets the sources of an older release make examples: see run.sh."""
import pathlib, sys

root = pathlib.Path(sys.argv[1])


def change(path, old, new):
    p = root / path
    s = p.read_text()
    if "before;" in s or "sample" in s:
        return
    assert old in s, f"{p} has no {old!r}"
    p.write_text(s.replace(old, new, 1))


change("sdk/crates/proto/src/lib.rs", "pub mod secrets;\n", "#[cfg(feature = \"sample\")]\npub mod sample;\npub mod secrets;\n")
change(
    "sdk/crates/proto/Cargo.toml",
    "[dependencies]\n",
    "[features]\nsample = [\"dep:serde_json\"]\n[dependencies]\nserde_json = { workspace = true, optional = true }\n",
)
change("core/crates/control/src/tests/mod.rs", "mod changes;\n", "mod before;\nmod changes;\n")
change(
    "core/crates/control/Cargo.toml",
    "[dev-dependencies]\n",
    "[dev-dependencies]\nkermanich-proto = { workspace = true, features = [\"sample\"] }\n",
)
