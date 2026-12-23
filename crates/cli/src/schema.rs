//! `kermanich schema`: files for editors, so that they complete names and mark mistakes while somebody types.
use crate::{
    Out,
    files::{self, at},
    usage,
};
use clap::Args;
use kermanich_types::schema::{For, file, folder, one};
use serde_json::{Value as Json, json};
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

const PLACE: &str = ".kermanich/schema";

#[derive(Args)]
pub struct Schema {
    /// Folder of the repository.
    #[arg(default_value = ".")]
    folder: PathBuf,
    /// Also this kind of a cloud, such as AWS::S3::Bucket. Those in the files are there without it.
    #[arg(long = "kind")]
    kinds: Vec<String>,
    /// Write nothing. Exit code 1: the files are missing or from another release.
    #[arg(long, conflicts_with = "print")]
    check: bool,
    /// Print the schema of one kind, or of Target, Namespace or Package, and write nothing.
    #[arg(long, value_name = "KIND")]
    print: Option<String>,
}
fn text(j: &Json) -> String {
    format!("{j:#}\n")
}
pub fn run(s: Schema) -> Out {
    if let Some(k) = &s.print {
        let name = kermanich_types::explain::kind(k).unwrap_or_else(|| k.clone());
        let j = one(&name).or_else(|| file(&name));
        let j = j.ok_or_else(|| usage(format!("there is no kind {k}")).fix("kermanich explain"))?;
        return Ok((text(&j), 0));
    }
    if let Some(k) = s.kinds.iter().find(|k| kermanich_types::get(k).is_none()) {
        let e = usage(format!("the type of {k} is not known on this computer"));
        return Err(e.fix("its publisher's file belongs into ~/.config/kermanich, named in types.yaml there"));
    }
    let full = s.folder.canonicalize().map_err(at(&s.folder))?;
    let root = files::root(&full).unwrap_or(&full).to_owned();
    let mut kinds: BTreeSet<String> = s.kinds.iter().cloned().collect();
    kinds.extend(used(&root));
    let kinds: Vec<&str> = kinds.iter().map(String::as_str).collect();
    let all = [
        ("targets.json", text(&folder(For::Target, &kinds))),
        ("packages.json", text(&folder(For::Package, &kinds))),
    ];
    let dir = root.join(PLACE);
    if s.check {
        let old = all.iter().find(|(n, t)| fs::read_to_string(dir.join(n)).ok().as_ref() != Some(t));
        return Ok(match old {
            None => ("The schemas are those of this program.\n".into(), 0),
            Some((n, _)) => (format!("{PLACE}/{n} is missing or old: kermanich schema\n"), 1),
        });
    }
    fs::create_dir_all(&dir).map_err(at(&dir))?;
    let mut out = String::from("Written:\n");
    for (n, t) in &all {
        fs::write(dir.join(n), t).map_err(at(&dir))?;
        out += &format!("  {PLACE}/{n}\n");
    }
    Ok((out + &code(&root)?, 0))
}
/// Kinds of clouds that the files name, as far as their types are known here.
fn used(root: &Path) -> Vec<String> {
    let mut out = vec![];
    for p in files::search(root) {
        let text = fs::read_to_string(&p).unwrap_or_default();
        let kinds = text.lines().filter_map(|l| l.strip_prefix("kind: ")).map(|k| k.trim().trim_matches('"'));
        out.extend(
            kinds.filter(|k| k.contains("::") && kermanich_types::get(k).is_some()).map(str::to_owned),
        );
    }
    out
}
/// Settings of VS Code. A file that is there belongs to somebody, and may have comments that would be lost.
fn code(root: &Path) -> Result<String, kermanich_proto::Fault> {
    let schemas = json!({"yaml.schemas": {
        format!("{PLACE}/targets.json"): ["targets/**/*.yaml", "targets/**/*.yml"],
        format!("{PLACE}/packages.json"): ["packages/**/*.yaml", "packages/**/*.yml"],
    }});
    let file = root.join(".vscode/settings.json");
    let other = format!(
        "In a JetBrains editor: Settings, Languages & Frameworks, Schemas and DTDs, JSON Schema Mappings: {PLACE}/targets.json for the folder targets, packages.json for packages.\n"
    );
    match fs::read_to_string(&file) {
        Ok(t) if t.contains(&format!("{PLACE}/targets.json")) => Ok(other),
        Ok(_) => Ok(format!(
            "\nAdd this to .vscode/settings.json, for the extension \"YAML\" of Red Hat:\n{}{other}",
            text(&schemas)
        )),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let dir = root.join(".vscode");
            fs::create_dir_all(&dir).map_err(at(&dir))?;
            fs::write(&file, text(&schemas)).map_err(at(&file))?;
            Ok(format!(
                "  .vscode/settings.json\n\nVS Code needs the extension \"YAML\" of Red Hat.\n{other}"
            ))
        }
        Err(e) => Err(at(&file)(e)),
    }
}
