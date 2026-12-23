//! The docs of kermanich: Markdown in `core/docs`, made into plain files for a web server, and guides whose
//! commands a program carries out. No part of the product.
//!
//! - `page`: what stands in a file: blocks, links, headings, and the HTML.
//! - `site`: the whole of it, with navigation, search and versions.
//! - `kinds`: the reference of all kinds, made from their definitions.
//! - `run`: carries a guide out on machines and compares what is printed.
//! - `check`: what has to be true of the text without any machine.
pub mod check;
pub mod kinds;
pub mod page;
pub mod run;
pub mod site;

use std::path::{Path, PathBuf};

/// `core/docs` of this checkout.
pub fn folder() -> PathBuf {
    let here = || Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs");
    // A program that was built in one copy of the repository may work for another.
    std::env::var_os("KERM_DOCS_FOLDER").map_or_else(here, PathBuf::from)
}

/// The first YAML below this heading of a page, for a test that gives it to the program that reads such a file.
pub fn example(page: &str, heading: &str) -> String {
    let text = std::fs::read_to_string(folder().join(page)).unwrap_or_default();
    let below =
        text.split_once(&format!("\n## {heading}\n")).map(|t| t.1.split("\n## ").next().unwrap_or_default());
    let yaml = below.and_then(|t| t.split_once("\n```yaml part\n")?.1.split_once("```"));
    yaml.unwrap_or_else(|| panic!("{page} has no example below `{heading}`")).0.into()
}

/// Compares a file that is made from the code with what the code says now. `KERM_DOCS=write` writes it instead.
/// The error is for a test.
pub fn keep(file: &str, text: &str) -> Result<(), String> {
    let p = folder().join(file);
    if std::env::var_os("KERM_DOCS").is_some_and(|v| v == "write") {
        std::fs::create_dir_all(p.parent().expect("it is in the folder")).map_err(|e| e.to_string())?;
        return std::fs::write(&p, text).map_err(|e| format!("{}: {e}", p.display()));
    }
    let is = std::fs::read_to_string(&p).unwrap_or_default();
    if is == text {
        return Ok(());
    }
    let differs = is.lines().zip(text.lines()).position(|(a, b)| a != b);
    let line = differs.unwrap_or_else(|| is.lines().count().min(text.lines().count()));
    Err(format!(
        "docs/{file} is not what the code says, from line {}:\n  docs: {}\n  code: {}\nWrite it anew: \
         KERM_DOCS=write cargo test --workspace docs_",
        line + 1,
        is.lines().nth(line).unwrap_or("(ends)"),
        text.lines().nth(line).unwrap_or("(ends)")
    ))
}

/// Text of the code in one cell of a table, or in one line. `<` begins HTML in Markdown, except between backticks.
pub fn cell(t: &str) -> String {
    let parts = t.replace('|', "\\|").replace('\n', " ");
    let plain = |(i, p): (usize, &str)| if i % 2 == 0 { p.replace('<', "\\<") } else { p.to_owned() };
    parts.split('`').enumerate().map(plain).collect::<Vec<_>>().join("`")
}
