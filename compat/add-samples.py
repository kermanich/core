"""Lets the sources of an older release make examples: see run.sh."""
import pathlib, re, sys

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

if "mod words;" not in (root / "sdk/crates/types/src/lib.rs").read_text():
    change("sdk/crates/types/src/lib.rs", "\npub mod ", "\n#[cfg(test)]\nmod words;\npub mod ")
(root / "sdk/crates/types/src/known.txt").touch()

# Lines for tables and types that this release does not have.
control = root / "core/crates/control/src"
source = "".join(f.read_text() for f in control.rglob("*.rs") if "tests" not in f.parts)
modules = {f.stem if f.stem != "mod" else f.parent.name for f in control.rglob("*.rs")}
# The path of each file as Rust writes it, and where a type stands that has moved since.
paths = {"::".join(p for p in f.relative_to(control).with_suffix("").parts if p != "mod"): f for f in control.rglob("*.rs")}
def moved(path, name):
    if path in paths:
        return None
    return next((p for p, f in paths.items() if "tests" not in f.parts and f"struct {name} " in f.read_text()), None)
before = control / "tests/before.rs"
out, skipped = [], []
for l in before.read_text().splitlines(keepends=True):
    row = re.match(r"\s+\$f::<([a-z_:]+)::(\w+)>\(", l)
    table = re.match(r'    "(\w+)",$', l)
    old = row and not (f"struct {row[2]} " in source and set(row[1].split("::")) <= modules)
    if old or table and f'"{table[1]}"' not in source:
        skipped.append((row or table)[0].strip())
        continue
    if row and (there := moved(row[1], row[2])):
        l = l.replace(f"<{row[1]}::", f"<crate::{there}::")
        print(f"{row[2]} stands in {there} there")
    out.append(l)
# And imports of modules that are not there.
def there(m):
    names = [n for n in re.split(r"[,\s]+", m[1]) if n.split("::")[0] in modules]
    return "use crate::{" + ", ".join(names) + "};"
before.write_text(re.sub(r"use crate::\{(.*?)\};", there, "".join(out), flags=re.S))
print("not in this release:", *skipped)
