//! `kermanich man`: a page for every command, in the language of man (mdoc's older sister, `man(7)`), which
//! every system reads. The same bytes on every machine, so that a release can be compared.
use crate::{Out, book, files::at};
use clap::{Arg, Args, Command};
use std::{fmt::Write as _, fs, path::PathBuf};

#[derive(Args)]
pub struct Man {
    /// Folder for the pages, such as ~/.local/share/man/man1. It is made when it is not there.
    folder: PathBuf,
}
pub fn run(m: &Man) -> Out {
    fs::create_dir_all(&m.folder).map_err(at(&m.folder))?;
    let pages = pages();
    for (name, text) in &pages {
        let p = m.folder.join(name);
        fs::write(&p, text).map_err(at(&p))?;
    }
    Ok((format!("{} pages in {}. Read one: man kermanich-plan\n", pages.len(), m.folder.display()), 0))
}
/// Names of files and their text.
pub fn pages() -> Vec<(String, String)> {
    let mut c = book::command();
    c.build();
    let all = book::all(&c);
    let mut to = vec![("kermanich.1".to_owned(), first(&c, &all))];
    to.extend(all.iter().map(|(path, s)| {
        let name = format!("kermanich-{}", path.replace(' ', "-"));
        (format!("{name}.1"), page(&name, path, s, &all))
    }));
    to
}

/// Nothing in a text may be taken for a command of the page.
fn plain(t: &str) -> String {
    let t = t.replace('\\', "\\e").replace('-', "\\-");
    let one = |l: &str| if l.starts_with(['.', '\'']) { format!("\\&{l}") } else { l.to_owned() };
    t.lines().map(one).collect::<Vec<_>>().join("\n")
}
fn paragraphs(t: &str) -> String {
    t.split("\n\n").map(plain).collect::<Vec<_>>().join("\n.PP\n")
}
fn head(name: &str, about: &str) -> String {
    format!(
        ".TH {} 1 \"\" \"kermanich {}\" \"kermanich\"\n.SH NAME\n{} \\- {}\n",
        plain(&name.to_uppercase()),
        plain(&crate::version()),
        plain(name),
        plain(about)
    )
}
fn text_of(c: &Command) -> String {
    let t = c.get_long_about().or(c.get_about()).map(|t| t.to_string()).unwrap_or_default();
    let t = t.trim().to_owned();
    if t.ends_with(['.', '?', ':']) || t.is_empty() { t } else { t + "." }
}
fn first(c: &Command, all: &[(String, &Command)]) -> String {
    let mut t = head("kermanich", &book::about(c));
    t += ".SH SYNOPSIS\n.B kermanich\n.I command\n[options]\n.SH COMMANDS\n";
    for (path, s) in all.iter().filter(|a| !a.0.contains(' ')) {
        let _ = write!(t, ".TP\n.BR kermanich\\-{} (1)\n{}\n", plain(path), plain(&book::about(s)));
    }
    t + &options(c) + EXIT
}
const EXIT: &str = ".SH EXIT STATUS\n0: done. 1: an error, or a mistake was found.\n.B kermanich plan\nalso says 2: there are changes, and 3: a person is needed.\n";

fn page(name: &str, path: &str, c: &Command, all: &[(String, &Command)]) -> String {
    let mut t = head(name, &book::about(c));
    let usage = c.clone().render_usage().to_string();
    let usage = usage.trim_start_matches("Usage: ").split_whitespace().collect::<Vec<_>>().join(" ");
    let _ = write!(t, ".SH SYNOPSIS\n{}\n.SH DESCRIPTION\n{}\n", plain(&usage), paragraphs(&text_of(c)));
    let below: Vec<_> = all
        .iter()
        .filter(|(p, _)| p.strip_prefix(path).is_some_and(|r| r.starts_with(' ') && !r[1..].contains(' ')))
        .collect();
    if !below.is_empty() {
        t += ".SH COMMANDS\n";
        for (p, s) in below {
            let p = p.replace(' ', "-");
            let _ = write!(t, ".TP\n.BR kermanich\\-{} (1)\n{}\n", plain(&p), plain(&book::about(s)));
        }
    }
    t += &options(c);
    if let Some(e) = c.get_after_help() {
        t += ".SH EXAMPLES\n.nf\n";
        for l in e.to_string().lines().skip(1) {
            t += &(plain(l.trim_start()) + "\n");
        }
        t += ".fi\n";
    }
    let above = match path.rsplit_once(' ') {
        Some((a, _)) => format!("kermanich-{}", a.replace(' ', "-")),
        None => "kermanich".into(),
    };
    t + ".SH SEE ALSO\n.BR " + &plain(&above) + " (1)\n"
}
fn options(c: &Command) -> String {
    let shown = |a: &&Arg| !a.is_hide_set() && !matches!(a.get_id().as_str(), "help" | "version");
    let (places, named): (Vec<_>, Vec<_>) = c.get_arguments().filter(shown).partition(|a| a.is_positional());
    let mut t = String::new();
    for (title, list) in [("ARGUMENTS", places), ("OPTIONS", named)] {
        if list.is_empty() {
            continue;
        }
        let _ = writeln!(t, ".SH {title}");
        for a in list {
            let _ = write!(t, ".TP\n{}\n{}\n", plain(&heading(a)), describe(a));
        }
    }
    t
}
fn heading(a: &Arg) -> String {
    let value = || {
        let n = a.get_value_names().map(|n| n.iter().map(|n| n.to_string()).collect::<Vec<_>>().join(" "));
        format!("<{}>", n.unwrap_or_else(|| a.get_id().as_str().to_uppercase()))
    };
    if a.is_positional() {
        return value();
    }
    let names: Vec<String> = a
        .get_short()
        .map(|s| format!("-{s}"))
        .into_iter()
        .chain(a.get_long().map(|l| format!("--{l}")))
        .collect();
    let names = names.join(", ");
    if a.get_action().takes_values() { format!("{names} {}", value()) } else { names }
}
fn describe(a: &Arg) -> String {
    let mut t = a.get_long_help().or(a.get_help()).map(|h| h.to_string()).unwrap_or_default();
    let mut more = |s: String| t = format!("{} {s}", t.trim_end()).trim_start().to_owned();
    if a.get_action().takes_values() {
        let one: Vec<String> = a.get_possible_values().iter().map(|v| v.get_name().to_owned()).collect();
        if !one.is_empty() {
            more(format!("One of {}.", one.join(", ")));
        }
        let usual: Vec<_> = a.get_default_values().iter().map(|v| v.to_string_lossy()).collect();
        if usual.iter().any(|u| !u.is_empty()) {
            more(format!("Default: {}.", usual.join(", ")));
        }
    }
    if let Some(e) = a.get_env() {
        more(format!("Also from the environment: {}.", e.to_string_lossy()));
    }
    let t = if t.is_empty() { "Needed.".to_owned() } else { t };
    plain(&t.replace("\n\n", "\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_command_has_a_page_and_it_is_the_same_each_time() {
        let all = pages();
        assert_eq!(all, pages());
        assert!(all.len() > 90, "{}", all.len());
        let of = |n: &str| &all.iter().find(|p| p.0 == n).unwrap().1;
        let plan = of("kermanich-plan.1");
        assert!(plan.contains(".SH EXAMPLES\n.nf\nkermanich plan targets/dev\n"), "{plan}");
        assert!(of("kermanich-node-power.1").contains(".BR kermanich\\-node\\-power\\-set (1)"));
        assert!(!of("kermanich.1").contains("complete)"));
        for (name, t) in &all {
            for l in t.lines().filter(|l| l.starts_with(['.', '\''])) {
                let word = l.split(' ').next().unwrap();
                let known = [".TH", ".SH", ".TP", ".BR", ".B", ".I", ".PP", ".nf", ".fi"];
                assert!(known.contains(&word), "{name}: {l}");
            }
        }
    }
    #[test]
    fn text_is_never_a_command() {
        assert_eq!(plain(".SH x\n'a -b \\n"), "\\&.SH x\n\\&'a \\-b \\en");
    }
}
