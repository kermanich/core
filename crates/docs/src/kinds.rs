//! The reference of the kinds, made from their definitions: `reference/kinds/<kind>.md`.
use crate::cell;
use kermanich_model::{
    Definition, Field, Loss, OnChange, Type,
    definition::{BUILD, Form},
};
use std::fmt::Write;

/// Every kind of ours that people write, and the parts of them.
pub fn all() -> Vec<&'static Definition> {
    let own = kermanich_types::all().values().filter(|d| !d.name.starts_with("sim/"));
    own.chain(kermanich_types::parts().values()).collect()
}
pub fn is_part(d: &Definition) -> bool {
    d.name.starts_with("part/") || is_file(d)
}
/// A file of its own, such as target.yaml, and no object.
fn is_file(d: &Definition) -> bool {
    d.name.starts_with("file/")
}

pub fn type_name(f: &Field) -> String {
    let of_part = |(p, list): &(String, bool)| {
        let one = format!("[{p}]({p}.md)");
        if *list { format!("list: {one}") } else { one }
    };
    match f.shape() {
        Type::Any | Type::Shared(_) if f.like.is_some() => f.like.as_ref().map(of_part).unwrap_or_default(),
        Type::Either(l) => l.iter().map(type_name).collect::<Vec<_>>().join(" or "),
        Type::Text { .. } if f.form == Some(Form::Label) => "`Kind/name`".into(),
        Type::Text { .. } if f.form == Some(Form::Size) => "size, such as `512Mi`".into(),
        Type::Bool => "true or false".into(),
        Type::Int { min, max } if *max == i64::MAX || *max == i64::from(u32::MAX) => {
            format!("number from {min}")
        }
        Type::Int { min, max } => format!("number, {min} to {max}"),
        Type::Number => "number".into(),
        Type::Text { .. } => "text".into(),
        Type::Enum(v) => v.iter().map(|v| format!("`{v}`")).collect::<Vec<_>>().join(", "),
        Type::Size => "size, such as `512Mi`".into(),
        Type::Cpu => "CPUs, such as `500m`".into(),
        Type::Duration => "time, such as `30s`".into(),
        Type::Count => "number or share, such as `25%`".into(),
        Type::Ref(k) if k.is_empty() => "`Kind/name`".into(),
        Type::Ref(k) => k.iter().map(|k| format!("`{k}/name`")).collect::<Vec<_>>().join(" or "),
        Type::List(f) => format!("list: {}", type_name(f)),
        Type::Map(f) => format!("by name: {}", type_name(f)),
        Type::Object(m) if m.len() == 1 => format!("{{{}: …}}", m.keys().next().map_or("", |k| k)),
        Type::Object(_) => "fields below".into(),
        _ => "any data".into(),
    }
}
/// What happens when somebody changes this field of an object that exists.
fn change(f: &Field, above: &OnChange) -> (OnChange, String) {
    let own = f.on_change.unwrap_or(*above);
    let mut t = match own {
        OnChange::InPlace => "in place",
        OnChange::NewVersion => "new version",
        OnChange::Restart => "restart",
        OnChange::Replace => "replaced by a new one",
        OnChange::Migrate => "moved over",
        OnChange::Refused => "refused",
        OnChange::TryInPlace => "in place, or refused",
    }
    .to_owned();
    if f.grow_only {
        t = "can only grow".into();
    }
    if let Some(l) = &f.smaller_loses {
        let _ = write!(t, ". Less loses {l}, so a person signs");
    }
    (own, t)
}

/// `example` is a file that the tests check like any other.
pub fn page(d: &Definition, example: Option<&str>) -> String {
    let kind = d.kind();
    let mut o = format!("# {kind}\n\n{}\n", cell(&d.about));
    let part = is_part(d);
    if d.holds_data {
        o += "\n> It holds data. Deleting it, or a change that loses some of it, waits for a [signature](../../operate/approvals.md).\n";
    }
    let aws = |f: &Field| matches!(f.shape(), Type::Enum(v) if v.iter().any(|v| v == "aws"));
    if matches!(d.spec.shape(), Type::Object(m) if m.get("class").is_some_and(aws)) {
        o += "\n> `class: aws` has only met a simulated AWS so far.\n";
    }
    if ["Target", "Package"].contains(&kind) {
        o += "\nHow targets and packages work together: [One package, several places](../../develop/packages.md).\n";
    }
    if let Some(e) = example {
        let _ = write!(
            o,
            "\n## Example\n\n```yaml{}\n{}\n```\n",
            if is_file(d) { " part" } else { "" },
            e.trim_end()
        );
    }
    let _ = write!(o, "\n## Fields\n\n{}", if part { "" } else { "All of them stand below `spec`. " });
    o += "How to read the table: [Kinds](index.md#how-to-read-a-page).\n\n";
    o += match part {
        true => "| Field | Type | Default | Meaning |\n|---|---|---|---|\n",
        false => "| Field | Type | Default | A change | Meaning |\n|---|---|---|---|---|\n",
    };
    let mut later = vec![];
    rows(&d.spec, "", &OnChange::InPlace, part, &mut o, &mut later);
    if !later.is_empty() {
        let l: Vec<String> = later.iter().map(|l| format!("`{l}`")).collect();
        let _ = write!(
            o,
            "\n## Planned\n\nThese names are kept for later. A file that uses one is refused: {}.\n",
            l.join(", ")
        );
    }
    if !d.operations.is_empty() {
        let _ = writeln!(
            o,
            "\n## Operations\n\n`kermanich operate {kind}/<name> <operation>` starts one.\n\n| Operation | What it loses |\n|---|---|"
        );
        for (name, x) in &d.operations {
            let l = match &x.loss {
                Loss::Nothing => "nothing".into(),
                Loss::Data => "data, so a person signs".into(),
                Loss::Named(l) => format!("{l}, so a person signs"),
            };
            let _ = writeln!(o, "| `{name}` | {} |", cell(&l));
        }
    }
    if !part {
        let _ = write!(
            o,
            "\nOn the command line: `kermanich explain {kind}`. Version of this kind: {}.\n",
            d.version
        );
    }
    o
}
fn rows(f: &Field, at: &str, above: &OnChange, part: bool, o: &mut String, later: &mut Vec<String>) {
    let mut inner = f.shape();
    let mut at = at.to_owned();
    while let Type::List(x) | Type::Map(x) = inner {
        at += if matches!(inner, Type::List(_)) { "[]" } else { ".*" };
        inner = x.shape();
    }
    let Type::Object(m) = inner else { return };
    let mut all: Vec<_> = m.iter().collect();
    all.sort_by_key(|(_, f)| f.order);
    for (k, f) in all {
        let path = if at.is_empty() { k.clone() } else { format!("{at}.{k}") };
        if f.since > BUILD {
            later.push(path);
            continue;
        }
        let default = match &f.default {
            _ if f.required => "**required**".into(),
            Some(d) => {
                d.to_json().map(|j| format!("`{}`", j.to_string().trim_matches('"'))).unwrap_or_default()
            }
            None => String::new(),
        };
        let (own, change) = change(f, above);
        let change = if part { String::new() } else { format!(" {} |", cell(&change)) };
        let (kind, about) = (cell(&type_name(f)), cell(&f.about));
        let _ = writeln!(o, "| `{path}` | {kind} | {default} |{change} {about} |");
        rows(f, &path, &own, part, o, later);
    }
}
