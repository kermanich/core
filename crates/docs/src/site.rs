//! All pages, as plain files: `<out>/<version>/…`. Without a script everything can be read and found; a small one
//! adds the search box, the button that copies and the note that a newer version exists.
use crate::page::{Page, blanks, escape, read};
use serde_json::json;
use std::{
    collections::BTreeMap,
    fmt::Write,
    fs,
    path::{Path, PathBuf},
};

const STYLE: &str = include_str!("style.css");
const SCRIPT: &str = include_str!("docs.js");
const ICON: &str = include_str!("icon.svg");

/// One entry of `SUMMARY.md`.
#[derive(Clone, Debug)]
pub struct Entry {
    pub door: String,
    pub title: String,
    /// `try/first-service.md`
    pub file: String,
    pub depth: usize,
}
pub struct Site {
    pub entries: Vec<Entry>,
    pub pages: BTreeMap<String, Page>,
    /// By page: hash of its steps, and what the last run of it was.
    pub runs: serde_json::Value,
}

/// `SUMMARY.md` as mdBook reads it: `# Door`, then a list of links.
pub fn summary(text: &str) -> Result<Vec<Entry>, String> {
    let (mut door, mut out) = (String::new(), vec![]);
    for (i, l) in text.lines().enumerate().filter(|(_, l)| !l.trim().is_empty()) {
        if let Some(d) = l.strip_prefix("# ") {
            door = d.into();
            continue;
        }
        let entry = l.trim_start().strip_prefix("- [").and_then(|r| r.strip_suffix(')')?.split_once("]("));
        let (title, file) =
            entry.ok_or_else(|| format!("SUMMARY.md, line {}: not `- [Title](file.md)`", i + 1))?;
        let depth = (l.len() - l.trim_start().len()) / 2;
        out.push(Entry { door: door.clone(), title: title.into(), file: file.into(), depth });
    }
    Ok(out)
}
/// Every Markdown file below, as `try/first-service.md`.
pub fn files(folder: &Path) -> Vec<String> {
    let (mut out, mut open) = (vec![], vec![PathBuf::new()]);
    while let Some(d) = open.pop() {
        for e in fs::read_dir(folder.join(&d)).into_iter().flatten().flatten() {
            let p = d.join(e.file_name());
            if folder.join(&p).is_dir() {
                open.push(p);
            } else if p.extension().is_some_and(|x| x == "md") {
                out.push(p.to_string_lossy().into_owned());
            }
        }
    }
    out.sort();
    out
}

impl Site {
    /// Reads the folder, and says everything that is wrong with it at once.
    pub fn load(folder: &Path) -> Result<Site, Vec<String>> {
        let text = |f: &str| fs::read_to_string(folder.join(f)).map_err(|e| format!("{f}: {e}"));
        let entries = text("SUMMARY.md").and_then(|t| summary(&t)).map_err(|e| vec![e])?;
        let (mut pages, mut bad) = (BTreeMap::new(), vec![]);
        for f in files(folder).into_iter().filter(|f| f != "SUMMARY.md") {
            match text(&f).and_then(|t| read(&t).map_err(|e| format!("{f}: {e}"))) {
                Ok(p) => _ = pages.insert(f, p),
                Err(e) => bad.push(e),
            }
        }
        for e in entries.iter().filter(|e| !pages.contains_key(&e.file)) {
            bad.push(format!("SUMMARY.md names {}, which is not there", e.file));
        }
        for f in pages.keys().filter(|f| !entries.iter().any(|e| e.file == **f)) {
            bad.push(format!("{f} is not in SUMMARY.md, so nobody finds it"));
        }
        let runs = text("runs.json").ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        if bad.is_empty() { Ok(Site { entries, pages, runs }) } else { Err(bad) }
    }

    /// Writes one version. `all` is every version that is on the server, the newest release first.
    pub fn write(&self, out: &Path, version: &str, all: &[String]) -> std::io::Result<()> {
        let to = out.join(version);
        let _ = fs::remove_dir_all(&to);
        let put = |f: &str, t: &str| {
            let p = to.join(f);
            fs::create_dir_all(p.parent().expect("it is in a folder"))?;
            fs::write(p, t)
        };
        put("style.css", STYLE)?;
        put("docs.js", SCRIPT)?;
        put("icon.svg", ICON)?;
        let mut words = vec![];
        for e in &self.entries {
            let p = &self.pages[&e.file];
            put(&html_name(&e.file), &self.page(e, p, version))?;
            for h in &p.headings {
                words.push(json!([html_name(&e.file), h.id, p.title, h.text, h.words, e.door]));
            }
        }
        let list = read(&self.list()).expect("our own text");
        let e = Entry { door: String::new(), title: list.title.clone(), file: "all.md".into(), depth: 0 };
        put("all.html", &self.page(&e, &list, version))?;
        // A script and not JSON, so that the search also works in a folder that is opened without a server.
        put("search.js", &format!("window.docsIndex={};\n", serde_json::Value::from(words)))?;
        let names: String =
            self.entries.iter().map(|e| e.file.trim_end_matches(".md").to_owned() + "\n").collect();
        put("pages.txt", &names)?;

        let newest = all.iter().find(|v| *v != "next").or(all.first()).map_or(version, String::as_str);
        fs::write(out.join("versions.js"), format!("window.docsNewest={};\n", json!(newest)))?;
        fs::write(out.join("index.html"), versions(all, newest))
    }

    /// Everything on one page, for whoever has no script: the search of the browser finds it there.
    fn list(&self) -> String {
        let mut o = "# All pages\n\nEvery page with its headings.\n".to_owned();
        let mut door = "";
        for e in &self.entries {
            if e.door != door {
                door = &e.door;
                let _ = writeln!(o, "\n## {door}\n");
            }
            let under = self.pages[&e.file].headings.iter().filter(|h| h.level == 2);
            let under: Vec<String> = under.map(|h| format!("[{}]({}#{})", h.text, e.file, h.id)).collect();
            let _ = writeln!(o, "- [{}]({}) {}", e.title, e.file, under.join(" · "));
        }
        o
    }

    fn page(&self, e: &Entry, p: &Page, version: &str) -> String {
        let up = "../".repeat(e.file.matches('/').count());
        let link = |f: &str| format!("{up}{}", html_name(f));
        let mut doors = String::new();
        let mut seen: Vec<&str> = vec![""];
        for x in &self.entries {
            if seen.contains(&x.door.as_str()) {
                continue;
            }
            seen.push(&x.door);
            let here = if x.door == e.door { " aria-current=\"true\"" } else { "" };
            let _ = write!(doors, "<li><a href=\"{}\"{here}>{}</a></li>", link(&x.file), escape(&x.door));
        }
        let (mut menu, mut depth) = (String::new(), 0);
        let of_door: Vec<&Entry> = self.entries.iter().filter(|x| x.door == e.door).collect();
        for (i, x) in of_door.iter().enumerate() {
            while depth < x.depth {
                menu += "<ul>";
                depth += 1;
            }
            while depth > x.depth {
                menu += "</ul></li>";
                depth -= 1;
            }
            let here = if x.file == e.file { " aria-current=\"page\"" } else { "" };
            let _ = write!(menu, "<li><a href=\"{}\"{here}>{}</a>", link(&x.file), escape(&x.title));
            if of_door.get(i + 1).is_none_or(|n| n.depth <= x.depth) {
                menu += "</li>";
            }
        }
        menu += &"</ul></li>".repeat(depth);
        let on: String = p.headings.iter().filter(|h| h.level == 2).fold(String::new(), |mut o, h| {
            let _ = write!(o, "<li><a href=\"#{}\">{}</a></li>", h.id, escape(&h.text));
            o
        });
        let on = match p.headings.iter().filter(|h| h.level == 2).count() > 2 {
            true => format!(
                "<nav class=\"on\" aria-label=\"On this page\"><h2>On this page</h2><ul>{on}</ul></nav>"
            ),
            false => String::new(),
        };
        let at = self.entries.iter().position(|x| x.file == e.file).unwrap_or(self.entries.len());
        let step = |i: Option<usize>, word: &str| {
            i.and_then(|i| self.entries.get(i)).map_or(String::new(), |x| {
                format!("<a href=\"{}\"><span>{word}</span> {}</a>", link(&x.file), escape(&x.title))
            })
        };
        let (before, after) = (
            step(at.checked_sub(1).filter(|_| at < self.entries.len()), "Before"),
            step(Some(at + 1), "Next"),
        );
        // The note about the test stands below the first paragraph.
        let (top, rest) = p.html.split_once("</p>\n").unwrap_or((&p.html, ""));
        // The list of headings comes after what everybody has to read first.
        let (rest, below) = rest.split_at(rest.find("<h2").unwrap_or(rest.len()));
        let tested = self.tested(&e.file, p);
        let (title, lead, door) = (escape(&p.title), escape(&p.lead), escape(&e.door));
        let menu = match of_door.is_empty() || e.door.is_empty() {
            true => String::new(),
            false => format!(
                "<details class=\"menu\" open><summary>{door}: all pages</summary><nav aria-label=\"{door}\"><ul>{menu}</ul></nav></details>"
            ),
        };
        format!(
            r##"<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'self'; script-src 'self'; img-src 'self'; form-action 'self'; base-uri 'none'">
<title>{title} · kermanich {version}</title>
<meta name="description" content="{lead}">
<link rel="icon" href="{up}icon.svg" type="image/svg+xml">
<link rel="stylesheet" href="{up}style.css">
<script src="{up}docs.js" defer data-up="{up}" data-version="{version}"></script>
</head>
<body>
<a class="skip-to" href="#text">Skip to the text</a>
<header><div class="edge"></div><div class="in"><a class="logo" href="{up}index.html"><img src="{up}icon.svg" width="34" height="34" alt="">kermanich <span>docs</span></a>
<nav aria-label="Parts of the docs"><ul class="doors">{doors}</ul></nav>
<div class="tools"><a href="{up}all.html">All pages</a> <a href="{up}../index.html">Version {version}</a></div></div></header>
<div class="in body">{menu}
<main id="text">
<article>{top}</p>
{tested}{rest}{on}{below}</article>
<nav class="steps" aria-label="Before and next">{before}{after}</nav>
</main></div>
<footer><div class="in"><span>Early work, not ready for production.</span> <span>Apache 2.0. No cookies, no tracking. <a href="https://github.com/kermanich/core/blob/main/docs/{file}">Source of this page</a></span></div></footer>
</body></html>
"##,
            file = e.file
        )
    }
    /// What a reader may expect of the commands on this page.
    fn tested(&self, file: &str, p: &Page) -> String {
        let shown = p.steps.iter().filter(|s| !s.hidden).count();
        if shown == 0 {
            return match p.skipped.is_empty() {
                true => String::new(),
                false => "<p class=\"tested no\">Nobody has carried this page out as it stands here. Below each command you see why.</p>\n".into(),
            };
        }
        let r = &self.runs[file];
        let text = |k: &str| r[k].as_str().map(escape).unwrap_or_default();
        let but = if p.skipped.is_empty() { "" } else { ", except those marked \"Not tested\"," };
        let (class, what) = match text("hash") {
            h if h.is_empty() => ("no", "A program can carry out the commands of this page, and has not done it yet on real machines.".to_owned()),
            h if h != p.steps_hash() => ("no", format!("The commands of this page changed after their last run on {}.", text("day"))),
            _ => ("yes", format!("All commands of this page{} ran on {}, on {}, and printed what is shown here.", but, text("day"), text("on"))),
        };
        let shown = p.commands.iter().map(|(_, c)| c);
        let yours = shown.filter_map(|c| blanks(c).first().map(|(a, b)| &c[*a..*b])).next().map_or(
            String::new(),
            |b| {
                format!(
                    " Replace the yellow parts, such as <code><var>{}</var></code>, with your own.",
                    escape(b)
                )
            },
        );
        format!("<p class=\"tested {class}\">{what}{yours}</p>\n")
    }
}
fn html_name(f: &str) -> String {
    format!("{}.html", f.trim_end_matches(".md"))
}
/// Where `/docs/` leads: the newest release, and a list for whoever has an older one.
fn versions(all: &[String], newest: &str) -> String {
    let list = all.iter().fold(String::new(), |mut o, v| {
        let what = match v.as_str() {
            "next" => " (what is being built)",
            v if v == newest => " (newest)",
            _ => "",
        };
        let _ = write!(o, "<li><a href=\"{0}/index.html\">{0}</a>{what}</li>", escape(v));
        o
    });
    format!(
        "<!DOCTYPE html>\n<html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
         <title>Docs of kermanich, by version</title><link rel=\"stylesheet\" href=\"{newest}/style.css\"></head>\
         <body><main class=\"in alone\"><h1>Docs of kermanich</h1><p class=\"lead\">Take the version that <code>kermanich --version</code> shows.</p>\
         <ul>{list}</ul></main></body></html>\n"
    )
}
