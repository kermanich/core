//! One page. CommonMark with tables, and a few words after the fence of a code block that say what it is:
//!
//! ~~~text
//! ```sh m1                          runs on the machine `m1` as root, in the order of the page
//! ```sh m1 until=2m                 again and again, until it prints what the next block shows
//! ```sh m1 code=2                   has to end with this exit code
//! ```sh m2 meanwhile               goes on while the next steps run on other machines
//! ```sh skip="needs a real account" shown, and never run. The reader sees why
//! ```out                            what the block before it prints. `…` is any text, a line `…` any lines,
//!                                   `<token>` a word that later commands may use
//! ```yaml m1:/root/shop/web.yaml    a file that the reader writes there
//! ```yaml m1:/root/x/web.yaml part  the same, with only some fields of an object
//! ```yaml                           an example. It is checked against the kinds
//! ```yaml part                      a piece of a file, not checked
//! ~~~
//!
//! What only the test needs is in a comment, which nobody sees:
//!
//! ~~~text
//! <!-- test m1
//! commands
//! ---
//! what they print
//! -->
//! <!-- given repository image -->  blanks that whoever runs the page has to fill
//! ~~~
use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, fmt::Write, time::Duration};

#[derive(Clone, Debug, PartialEq)]
pub struct Step {
    pub line: usize,
    pub machine: String,
    pub what: Do,
    /// What it has to print.
    pub out: Option<String>,
    pub until: Option<Duration>,
    pub code: i32,
    /// The next steps on other machines do not wait for its end.
    pub meanwhile: bool,
    /// Only for the test.
    pub hidden: bool,
}
#[derive(Clone, Debug, PartialEq)]
pub enum Do {
    Run(String),
    Write { path: String, text: String },
}
#[derive(Clone, Debug, PartialEq)]
pub struct Yaml {
    pub line: usize,
    pub text: String,
}
#[derive(Clone, Debug)]
pub struct Heading {
    pub level: u8,
    pub id: String,
    pub text: String,
    /// Everything below it up to the next heading, as words for the search.
    pub words: String,
}
#[derive(Clone, Debug, Default)]
pub struct Page {
    pub title: String,
    /// The first paragraph.
    pub lead: String,
    pub html: String,
    pub headings: Vec<Heading>,
    /// Address and line.
    pub links: Vec<(String, usize)>,
    pub steps: Vec<Step>,
    pub given: Vec<String>,
    /// Commands that are shown and never run, with the reason.
    pub skipped: Vec<(String, String)>,
    pub yaml: Vec<Yaml>,
    /// All commands of the page, run or not, with their line.
    pub commands: Vec<(usize, String)>,
    /// Commands within the text, which may leave out what the reader knows.
    pub inline: Vec<(usize, String)>,
}
impl Page {
    /// Changes when a command or what it prints changes, and not with the text around it.
    pub fn steps_hash(&self) -> String {
        let mut h = Sha256::new();
        for s in &self.steps {
            h.update(format!("{:?}\n", (&s.machine, &s.what, &s.out, &s.until, &s.code, &s.meanwhile)));
        }
        h.finalize().iter().take(8).fold(String::new(), |mut o, b| {
            let _ = write!(o, "{b:02x}");
            o
        })
    }
}

struct Info {
    lang: String,
    place: Option<String>,
    named: BTreeMap<String, String>,
}
/// Words, and `name="several words"`.
fn info(t: &str) -> Result<Info, String> {
    let (mut words, mut quoted) = (vec![String::new()], false);
    for c in t.chars() {
        match c {
            '"' => quoted = !quoted,
            ' ' if !quoted => words.push(String::new()),
            c => words.last_mut().expect("never empty").push(c),
        }
    }
    if quoted {
        return Err("a quote is not closed".into());
    }
    let mut words = words.into_iter().filter(|w| !w.is_empty());
    let mut out = Info { lang: words.next().unwrap_or_default(), place: None, named: BTreeMap::new() };
    for w in words {
        match w.split_once('=') {
            Some((k, v)) if ["until", "code", "skip"].contains(&k) => {
                out.named.insert(k.into(), v.into());
            }
            None if w == "meanwhile" || w == "part" && out.place.is_some() => {
                _ = out.named.insert(w, String::new())
            }
            _ if out.place.is_none() => out.place = Some(w),
            _ => return Err(format!("`{w}` is not known after a fence")),
        }
    }
    Ok(out)
}
fn time(t: &str) -> Result<Duration, String> {
    kermanich_model::units::duration(t).map(Duration::from_millis).ok_or(format!("`{t}` is no time"))
}

pub fn escape(t: &str) -> String {
    t.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}
/// Where `<token>` stands: small letters, digits and `-`.
pub fn blanks(t: &str) -> Vec<(usize, usize)> {
    let mut out = vec![];
    for (i, _) in t.match_indices('<') {
        let Some(end) = t[i..].find('>') else { break };
        let name = &t[i + 1..i + end];
        if name.starts_with(|c: char| c.is_ascii_lowercase())
            && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        {
            out.push((i, i + end + 1));
        }
    }
    out
}
fn code(t: &str) -> String {
    let (mut o, mut at) = (String::new(), 0);
    for (a, b) in blanks(t) {
        let _ = write!(o, "{}<var>{}</var>", escape(&t[at..a]), escape(&t[a..b]));
        at = b;
    }
    o + &escape(&t[at..])
}
fn slug(t: &str, seen: &mut BTreeMap<String, u32>) -> String {
    let mut s = String::new();
    for c in t.to_lowercase().chars() {
        match c {
            c if c.is_alphanumeric() => s.push(c),
            _ if !s.is_empty() && !s.ends_with('-') => s.push('-'),
            _ => {}
        }
    }
    let s = s.trim_end_matches('-').to_owned();
    let n = seen.entry(s.clone()).or_default();
    *n += 1;
    if *n == 1 { s } else { format!("{s}-{n}") }
}

pub fn read(text: &str) -> Result<Page, String> {
    let mut p = Page::default();
    let line = |at: usize| text[..at].bytes().filter(|b| *b == b'\n').count() + 1;
    let mut seen = BTreeMap::new();
    let mut o = String::new();
    // The text of the heading, first paragraph or head of a column that is open.
    let mut open: Option<String> = None;
    let mut fence: Option<(usize, String, String)> = None;
    let mut comment: Option<(usize, String)> = None;
    let mut heads: Vec<String> = vec![];
    let (mut column, mut in_head, mut quote, mut head_at) = (0, false, false, 0);
    for (e, at) in Parser::new_ext(text, Options::ENABLE_TABLES).into_offset_iter() {
        let l = line(at.start);
        let bad = |what: String| format!("line {l}: {what}");
        let words = match &e {
            Event::Text(t) if fence.is_none() => t.as_ref(),
            Event::Code(t) => t.as_ref(),
            Event::SoftBreak | Event::End(TagEnd::Paragraph | TagEnd::Item | TagEnd::TableCell) => " ",
            _ => "",
        };
        if let Some(w) = &mut open {
            w.push_str(words);
        } else if let Some(h) = p.headings.last_mut().filter(|_| !words.is_empty()) {
            h.words.push_str(words);
        }
        match e {
            Event::Start(Tag::HtmlBlock) => comment = Some((l, String::new())),
            Event::Html(t) | Event::InlineHtml(t) => match &mut comment {
                Some((_, c)) => c.push_str(&t),
                None => return Err(bad(format!("HTML is not allowed: {t}. Write `\\<` for the sign"))),
            },
            Event::End(TagEnd::HtmlBlock) => {
                let (l, c) = comment.take().expect("it was opened");
                let inner = c.trim().strip_prefix("<!--").and_then(|c| c.strip_suffix("-->"));
                let Some(inner) = inner else { return Err(format!("line {l}: HTML is not allowed: {c}")) };
                if let Some(t) = inner.trim().strip_prefix("given ") {
                    p.given.extend(t.split_whitespace().map(str::to_owned));
                } else if let Some(t) = inner.trim_start().strip_prefix("test ") {
                    let (first, body) = t.split_once('\n').unwrap_or((t, ""));
                    let i = info(&format!("sh {first}")).map_err(bad)?;
                    let (run, out) = match body.split_once("\n---\n") {
                        Some((r, out)) => (r, Some(out.trim_end().to_owned())),
                        None => (body, None),
                    };
                    p.steps.push(Step { hidden: true, out, ..step(l, &i, run.trim()).map_err(bad)? });
                }
            }

            Event::Start(Tag::CodeBlock(k)) => {
                let i = if let CodeBlockKind::Fenced(i) = k { i.into_string() } else { String::new() };
                fence = Some((l, i, String::new()));
            }
            Event::Text(t) if fence.is_some() => fence.as_mut().expect("just seen").2.push_str(&t),
            Event::End(TagEnd::CodeBlock) => {
                let (l, i, t) = fence.take().expect("it was opened");
                block(&mut p, &mut o, l, &i, t.trim_end()).map_err(|e| format!("line {l}: {e}"))?;
            }

            Event::Start(Tag::Heading { level, .. }) => {
                let level = match level {
                    HeadingLevel::H1 => 1,
                    HeadingLevel::H2 => 2,
                    HeadingLevel::H3 => 3,
                    _ => 4,
                };
                let before = p.headings.last().map_or(0, |h| h.level);
                if level > before + 1 || (level == 1) != p.title.is_empty() {
                    return Err(bad("one title, and no level of headings left out".into()));
                }
                let (id, text, words) = Default::default();
                p.headings.push(Heading { level, id, text, words });
                (open, head_at) = (Some(String::new()), o.len());
            }
            Event::End(TagEnd::Heading(_)) => {
                let t = open.take().unwrap_or_default();
                let inside = o.split_off(head_at);
                let id = slug(&t, &mut seen);
                let h = p.headings.last_mut().expect("set at the start");
                let n = h.level;
                if n == 1 {
                    p.title.clone_from(&t);
                    let _ = writeln!(o, "<h1 id=\"{id}\">{inside}</h1>");
                } else {
                    let to = escape(&t);
                    let _ = writeln!(
                        o,
                        "<h{n} id=\"{id}\">{inside}<a class=\"here\" href=\"#{id}\" aria-label=\"Link to: {to}\">#</a></h{n}>"
                    );
                }
                (h.id, h.text) = (id, t);
            }
            Event::Start(Tag::Paragraph) => {
                if p.lead.is_empty() && !p.title.is_empty() && !quote {
                    open = Some(String::new());
                    o.push_str("<p class=\"lead\">");
                } else {
                    o.push_str("<p>");
                }
            }
            Event::End(TagEnd::Paragraph) => {
                if let Some(t) = open.take() {
                    p.lead = t.trim_end().into();
                }
                o.push_str("</p>\n");
            }
            Event::Start(Tag::BlockQuote(_)) => {
                quote = true;
                o.push_str("<div class=\"note\">\n");
            }
            Event::End(TagEnd::BlockQuote(_)) => {
                quote = false;
                o.push_str("</div>\n");
            }
            Event::Start(Tag::List(None)) => o.push_str("<ul>\n"),
            Event::Start(Tag::List(Some(1))) => o.push_str("<ol>\n"),
            Event::Start(Tag::List(Some(n))) => _ = writeln!(o, "<ol start=\"{n}\">"),
            Event::End(TagEnd::List(ordered)) => o.push_str(if ordered { "</ol>\n" } else { "</ul>\n" }),
            Event::Start(Tag::Item) => o.push_str("<li>"),
            Event::End(TagEnd::Item) => o.push_str("</li>\n"),

            Event::Start(Tag::Table(_)) => {
                heads.clear();
                o.push_str("<table>\n");
            }
            Event::End(TagEnd::Table) => o.push_str("</tbody></table>\n"),
            Event::Start(Tag::TableHead) => {
                in_head = true;
                o.push_str("<thead><tr>");
            }
            Event::End(TagEnd::TableHead) => {
                in_head = false;
                // Two columns explain themselves, also below each other on a phone.
                if let Some(at) = o.rfind("<table>").filter(|_| heads.len() == 2) {
                    o.insert_str(at + 6, " class=\"two\"");
                }
                o.push_str("</tr></thead><tbody>\n");
            }
            Event::Start(Tag::TableRow) => {
                column = 0;
                o.push_str("<tr>");
            }
            Event::End(TagEnd::TableRow) => o.push_str("</tr>\n"),
            Event::Start(Tag::TableCell) if in_head => {
                open = Some(String::new());
                o.push_str("<th scope=\"col\">");
            }
            Event::End(TagEnd::TableCell) if in_head => {
                heads.push(open.take().unwrap_or_default().trim_end().into());
                o.push_str("</th>");
            }
            Event::Start(Tag::TableCell) => {
                // On a phone each cell stands alone, below the name of its column.
                let of = heads.get(column).map(|h| escape(h)).unwrap_or_default();
                let _ = write!(o, "<td data-of=\"{of}\"><div>");
                column += 1;
            }
            Event::End(TagEnd::TableCell) => o.push_str("</div></td>"),

            Event::Start(Tag::Emphasis) => o.push_str("<em>"),
            Event::End(TagEnd::Emphasis) => o.push_str("</em>"),
            Event::Start(Tag::Strong) => o.push_str("<strong>"),
            Event::End(TagEnd::Strong) => o.push_str("</strong>"),
            Event::Start(Tag::Link { dest_url, .. }) => {
                p.links.push((dest_url.to_string(), l));
                let _ = write!(o, "<a href=\"{}\">", escape(&address(&dest_url)));
            }
            Event::End(TagEnd::Link) => o.push_str("</a>"),
            Event::Text(t) => o.push_str(&escape(&t)),
            Event::Code(t) => {
                p.inline.push((l, t.to_string()));
                let _ = write!(o, "<code>{}</code>", code(&t));
            }
            Event::SoftBreak => o.push('\n'),
            Event::HardBreak => o.push_str("<br>\n"),
            Event::Rule => o.push_str("<hr>\n"),
            e => return Err(bad(format!("not supported: {e:?}"))),
        }
    }
    if p.title.is_empty() || p.lead.is_empty() {
        return Err("a page begins with `# Title` and a paragraph that says what it is for".into());
    }
    p.html = o;
    Ok(p)
}
/// `../operate/disks.md#full` becomes the address of the page.
fn address(a: &str) -> String {
    if a.contains("://") {
        return a.to_owned();
    }
    let (f, id) = a.split_once('#').map_or((a, String::new()), |(f, id)| (f, format!("#{id}")));
    f.strip_suffix(".md").map_or(f.to_owned(), |f| format!("{f}.html")) + &id
}

fn step(line: usize, i: &Info, text: &str) -> Result<Step, String> {
    let machine = i.place.clone().ok_or("on which machine? Or `skip=\"why no test runs it\"`")?;
    let until = i.named.get("until").map(|t| time(t)).transpose()?;
    let code = i.named.get("code").map_or(Ok(0), |c| c.parse()).map_err(|_| "`code` is a number")?;
    let meanwhile = i.named.contains_key("meanwhile");
    Ok(Step { line, machine, what: Do::Run(text.into()), out: None, until, code, meanwhile, hidden: false })
}
fn block(p: &mut Page, o: &mut String, line: usize, i: &str, t: &str) -> Result<(), String> {
    let i = info(i)?;
    if let Some(h) = p.headings.last_mut() {
        h.words.push_str(t);
        h.words.push(' ');
    }
    let mut show = |class: &str, above: &str, label: &str, below: &str| {
        let above = if above.is_empty() { String::new() } else { format!("<p>{above}</p>") };
        let (label, t) = (escape(label), code(t));
        let _ = writeln!(
            o,
            "<div class=\"block {class}\">{above}<pre tabindex=\"0\" aria-label=\"{label}\"><code>{t}</code></pre>{below}</div>"
        );
    };
    let place = |m: &str| match m {
        "you" => "On your computer".to_owned(),
        m => format!("On <b>{}</b>", escape(m)),
    };
    match i.lang.as_str() {
        "sh" => {
            p.commands.push((line, t.to_owned()));
            if let Some(why) = i.named.get("skip") {
                let above = i.place.as_deref().map(place).unwrap_or_default();
                let below = format!("<p class=\"skip\">Not tested: {}</p>", escape(why));
                show("run", &above, "Commands", &below);
                p.skipped.push((t.into(), why.clone()));
                return Ok(());
            }
            let s = step(line, &i, t)?;
            let mut below = String::new();
            if let Some(d) = s.until {
                let s = d.as_secs();
                let time = if s < 120 { format!("{s} seconds") } else { format!("{} minutes", s / 60) };
                below = format!("<p class=\"until\">Repeat it until it shows this. It may take {time}.</p>");
            }
            if s.meanwhile {
                below = "<p class=\"until\">Leave it running, and go on below.</p>".into();
            }
            show("run", &place(&s.machine), &format!("Commands on {}", s.machine), &below);
            p.steps.push(s);
        }
        "out" => {
            show("out", "", "What it prints", "");
            // What a command prints that never runs cannot be compared.
            let never = p.commands.last().map(|c| &c.1) == p.skipped.last().map(|s| &s.0);
            let last = p.steps.last_mut().filter(|s| s.out.is_none() && matches!(s.what, Do::Run(_)));
            match last {
                _ if never && !p.commands.is_empty() => {}
                Some(s) => s.out = Some(t.into()),
                None => return Err("`out` belongs after a block of commands".into()),
            }
        }
        "yaml" => match i.place.as_deref() {
            None => {
                show("file", "", "Example of a file", "");
                p.yaml.push(Yaml { line, text: t.into() });
            }
            Some("part") => show("file", "", "Part of a file", ""),
            Some(w) => {
                let (m, path) = w.split_once(':').ok_or("a file is `<machine>:<path>`")?;
                let above = format!("{}, the file <code>{}</code>", place(m), escape(path));
                show("file", &above, &format!("File {path}"), "");
                if !i.named.contains_key("part") {
                    p.yaml.push(Yaml { line, text: t.into() });
                }
                let what = Do::Write { path: path.into(), text: format!("{t}\n") };
                p.steps.push(Step { machine: m.into(), what, ..step(line, &i, "")? });
            }
        },
        "text" | "json" => show("", "", "Text", ""),
        l => return Err(format!("a block of `{l}`: use sh, out, yaml, json or text")),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: &str = "# Title\n\nWhat it is for.\n\n<!-- test m1\nmkdir a\n---\n…\n-->\n\n## Do `it`\n\n\
```sh m1 until=1m\nkermanich node add n2\n```\n\n```out\nkermanich-node join <token>\n```\n\n\
```sh skip=\"no account\"\naws x\n```\n\n| A | B |\n|---|---|\n| a \\| b | [x](../b.md#c) |\n";
    #[test]
    fn a_page_is_read() {
        let p = read(PAGE).unwrap();
        assert_eq!((p.title.as_str(), p.lead.as_str()), ("Title", "What it is for."));
        assert_eq!(p.steps.len(), 2);
        assert!(p.steps[0].hidden && p.steps[0].out.as_deref() == Some("…"), "{:?}", p.steps[0]);
        assert_eq!(p.steps[1].out.as_deref(), Some("kermanich-node join <token>"));
        assert_eq!(p.steps[1].until, Some(Duration::from_secs(60)));
        assert_eq!(p.skipped, [("aws x".into(), "no account".into())]);
        assert!(p.html.contains("<h2 id=\"do-it\">Do <code>it</code>"), "{}", p.html);
        assert!(p.html.contains("<var>&lt;token&gt;</var>"));
        assert!(p.html.contains("<td data-of=\"A\"><div>a | b</div></td>"), "{}", p.html);
        assert!(p.html.contains("href=\"../b.html#c\""));
        assert!(!p.html.contains("mkdir"), "what only the test needs is not shown");
        assert!(p.headings[1].words.contains("node add n2") && p.headings[1].words.contains("a | b x"));
    }
    #[test]
    fn a_command_says_where_it_runs_or_why_not() {
        for (block, why) in [
            ("```sh\nls\n```", "on which machine"),
            ("```bash m1\nls\n```", "use sh"),
            ("```out\nx\n```", "after a block"),
            ("<b>x</b>", "not allowed"),
            ("### Too deep", "left out"),
        ] {
            let e = read(&format!("# T\n\nLead.\n\n{block}\n")).unwrap_err();
            assert!(e.contains(why) && e.contains("line 5"), "{e}");
        }
    }
    #[test]
    fn the_hash_is_about_commands() {
        let page = |lead: &str, c: &str| read(&format!("# T\n\n{lead}\n\n```sh m1\n{c}\n```\n")).unwrap();
        assert_eq!(page("One.", "ls").steps_hash(), page("Two.", "ls").steps_hash());
        assert_ne!(page("One.", "ls").steps_hash(), page("One.", "ls -l").steps_hash());
    }
}
