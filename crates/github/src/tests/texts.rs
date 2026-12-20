use crate::{Outcome, render::*};
use kermanich_proto::exchange::{PlanFile, PlannedTarget};
use pulldown_cmark::{Event, Parser, Tag};

fn target(lines: &[&str], loses: &[&str], risky: &[&str]) -> PlannedTarget {
    let own = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    PlannedTarget {
        folder: "shop/eu".into(),
        hash: "h".into(),
        broken: vec![],
        lines: own(lines),
        counts: [("delete Database".to_owned(), loses.len() as u32), ("change Service".to_owned(), 2)].into(),
        loses: own(loses),
        risky: own(risky),
        happened: vec![],
    }
}
fn plan(installation: &str, targets: Vec<PlannedTarget>) -> PlanFile {
    PlanFile { installation: installation.into(), commit: "c1".into(), targets }
}
fn names(n: &[&str]) -> Vec<String> {
    n.iter().map(|s| s.to_string()).collect()
}
fn view<'a>(expected: &'a [String], plans: &'a [PlanFile], show: Show) -> View<'a> {
    View { commit: "c1", expected, plans, show }
}

#[test]
fn the_check_says_what_is_missing_broken_and_lost() {
    let all = names(&["dev", "eu", "us"]);
    let of = |plans: &[PlanFile]| {
        let c = check(&view(&all, plans, Show::Names));
        (c.outcome, c.title, c.summary)
    };
    let (o, t, s) = of(&[plan("dev", vec![]), plan("eu", vec![])]);
    assert_eq!((o, t.as_str()), (Outcome::Waiting, "plans received: 2 of 3"));
    assert!(s.contains("`us`"), "{s}");
    // Twice the same, a stranger and an old commit do not count.
    let mut old = plan("us", vec![]);
    old.commit = "c0".into();
    let (o, t, _) = of(&[plan("dev", vec![]), plan("dev", vec![]), plan("mars", vec![]), old]);
    assert_eq!((o, t.as_str()), (Outcome::Waiting, "plans received: 1 of 3"));
    let full = |t: PlannedTarget| [plan("dev", vec![]), plan("eu", vec![t]), plan("us", vec![])];
    assert_eq!(of(&full(target(&["a"], &[], &[]))).0, Outcome::Success);
    let (o, t, s) = of(&full(target(&["delete Database/db"], &["Database/db"], &["Database/db"])));
    assert_eq!((o, t.as_str()), (Outcome::Success, "plans received: 3 of 3, data would be lost"));
    assert!(s.contains("kermanich approve"), "{s}");
    let mut b = target(&[], &[], &[]);
    b.broken = names(&["target.yaml:3: unknown field"]);
    // Broken counts at once, also while others are missing.
    let (o, t, _) = of(&[plan("eu", vec![b])]);
    assert_eq!((o, t.as_str()), (Outcome::Failure, "plans received: 1 of 3, 1 broken"));
    // Nobody who plans is no reason for a green check.
    assert_eq!(check(&view(&[], &[], Show::Names)).outcome, Outcome::Waiting);
}

#[test]
fn what_loses_data_comes_first() {
    let all = names(&["dev", "us"]);
    let plans = [
        plan("dev", vec![target(&["replace Service/web", "change Service/web-two"], &[], &["Service/web"])]),
        plan(
            "us",
            vec![target(&["change Service/x", "delete Database/db"], &["Database/db", "Bucket/b"], &[])],
        ),
    ];
    let c = comment(&view(&all, &plans, Show::Names));
    let at = |s: &str| c.find(s).unwrap_or_else(|| panic!("{s} is missing in {c}"));
    // `Bucket/b` is named by no line, and is there all the same.
    assert!(at("`Bucket/b`") < at("`delete Database/db`"));
    assert!(at("`delete Database/db`") < at("`replace Service/web`"));
    assert!(at("`replace Service/web`") < at("#### Everything else"));
    assert!(at("#### Everything else") < at("`change Service/web-two`"));
}

#[test]
fn a_public_repository_shows_no_names() {
    assert_eq!(Show::of(true, false), Show::Counts);
    for (public, may) in [(true, true), (false, false), (false, true)] {
        assert_eq!(Show::of(public, may), Show::Names);
    }
    let all = names(&["secret-place", "other-place"]);
    let mut t = target(&["delete Database/secret-db"], &["Database/secret-db"], &["Database/secret-db"]);
    t.folder = "secret-folder".into();
    t.broken = names(&["secret-reason"]);
    t.happened = names(&["delete Database/secret-db", "secret-more"]);
    let plans = [plan("secret-place", vec![t])];
    let texts = |show| {
        let v = view(&all, &plans, show);
        let c = check(&v);
        [comment(&v), after_merge(&v), c.summary, c.title]
    };
    for t in texts(Show::Counts) {
        assert!(!t.contains("secret") && !t.contains("other-place"), "{t}");
    }
    let [open, after, ..] = texts(Show::Counts);
    assert!(open.contains("`delete Database`: 1") && open.contains("Data would be lost (1)"), "{open}");
    assert!(after.contains("without being planned: 1"), "{after}");
    // The same search finds them where they may be shown.
    let [open, after, ..] = texts(Show::Names);
    assert!(open.contains("secret-db") && after.contains("secret-more"));
}

#[test]
fn a_long_plan_is_cut_honestly() {
    let all = names(&["dev"]);
    let long: Vec<String> = (0..3_000).map(|i| format!("change Service/s{i} {}", "ü`".repeat(40))).collect();
    let mut t = target(&[], &["Database/db"], &[]);
    t.lines = long;
    t.lines.push("delete Database/db".into());
    let plans = [plan("dev", vec![t.clone()])];
    let c = comment(&view(&all, &plans, Show::Names));
    assert!(c.len() <= 60_000 && c.len() > 50_000, "{}", c.len());
    assert!(c.contains("`delete Database/db`"));
    let shown = c.matches("change Service/s").count();
    assert!(
        c.contains(&format!("…and {} more lines that do not fit here.", 3_000 - shown)),
        "{}",
        &c[c.len() - 200..]
    );
    t.loses = (0..3_000).map(|i| format!("Database/{i} {}", "x".repeat(50))).collect();
    t.counts = (0..9_000).map(|i| (format!("kind {i}"), 1)).collect();
    let plans = [plan("dev", vec![t])];
    let c = comment(&view(&all, &plans, Show::Names));
    assert!(c.len() <= 60_000 && c.contains("of them lose data**"));
    assert!(after_merge(&view(&all, &plans, Show::Names)).len() <= 60_000);
    let c = comment(&view(&all, &plans, Show::Counts));
    assert!(c.len() <= 60_000 && c.contains("more kinds that do not fit"), "{}", c.len());
}

#[test]
fn what_happened_next_to_what_was_planned() {
    let all = names(&["dev"]);
    let mut t = target(&["change Service/web", "delete Database/db", "create Job/x"], &["Database/db"], &[]);
    t.happened = names(&["create Job/x", "change Service/web", "restart Service/web"]);
    let plans = [plan("dev", vec![t])];
    let c = after_merge(&view(&all, &plans, Show::Names));
    for s in [
        "`delete Database/db` – planned, not done so far",
        "`change Service/web` – done as planned",
        "`create Job/x` – done as planned",
        "`restart Service/web` – **not planned**",
        "Done as planned: 2. Planned, not done so far: 1. Happened without being planned: 1.",
    ] {
        assert!(c.contains(s), "{s} is missing in {c}");
    }
}

/// What a reader of the Markdown would get outside of code: text, and whether there is anything
/// that links or is HTML.
fn outside(markdown: &str) -> (String, Vec<String>, Vec<String>) {
    let (mut text, mut live, mut code) = (String::new(), vec![], vec![]);
    for e in Parser::new(markdown) {
        match e {
            Event::Text(t) => text += &t,
            Event::Code(c) => code.push(c.to_string()),
            Event::Html(h) | Event::InlineHtml(h) => live.push(h.to_string()),
            Event::Start(t @ (Tag::Link { .. } | Tag::Image { .. } | Tag::CodeBlock(_))) => {
                live.push(format!("{t:?}"));
            }
            _ => {}
        }
    }
    (text, live, code)
}
const NASTY: [&str; 12] = [
    "@acme/everybody look",
    "` @acme/everybody `",
    "``` @acme ``` @acme `",
    "<img src=x onerror=alert(1)>",
    "[click](https://evil.example)",
    "https://evil.example",
    "a | b | @acme",
    "x\n\n# @acme\n\n<b>hi</b>",
    "x\r\n- @acme",
    "\\` @acme \\`",
    "--> <!-- @acme",
    "\u{202e}emca@ `\u{2028}@acme",
];

#[test]
fn files_cannot_speak_in_our_name() {
    let mut dice = fastrand::Rng::with_seed(7);
    let pieces = [
        "`",
        "``",
        "@acme",
        "<b>",
        "](http://evil.example)",
        "[",
        "\n",
        "\\",
        " ",
        "|",
        "*",
        "x",
        "\t",
        "&lt;",
    ];
    let mut words: Vec<String> = NASTY.iter().map(|s| s.to_string()).collect();
    for _ in 0..3_000 {
        words.push((0..dice.usize(1..12)).map(|_| pieces[dice.usize(..pieces.len())]).collect());
    }
    for w in &words {
        let mut t = target(&[w], &[w], &[w]);
        (t.folder, t.broken, t.happened) = (w.clone(), vec![w.clone()], vec![w.clone(), "y".into()]);
        t.counts = [(w.clone(), 1)].into();
        let all = vec![w.clone(), format!("{w}2")];
        let plans = [PlanFile { installation: w.clone(), commit: w.clone(), targets: vec![t] }];
        for show in [Show::Names, Show::Counts] {
            let v = View { commit: w, expected: &all, plans: &plans, show };
            for text in [comment(&v), after_merge(&v), check(&v).summary] {
                let (plain, live, _) = outside(&text);
                assert_eq!(live, [""; 0], "{w:?} in {text}");
                for bad in ["@", "evil", "acme", "<", "`"] {
                    assert!(!plain.contains(bad), "{w:?} gives {bad} in {text}");
                }
            }
        }
    }
    // A naive version is caught by the same look.
    let naive = |w: &str| outside(&format!("- `{w}`\n"));
    let caught = words.iter().filter(|w| {
        let (plain, live, _) = naive(w);
        !live.is_empty() || plain.contains('@')
    });
    assert!(caught.count() > 100);
}

#[test]
fn code_shows_what_was_there() {
    for w in ["plain", "a `b` c", "``", "`x", " x ", "a|b", "<b>"] {
        let (_, _, code) = outside(&format!("- {} end", crate::render::code(w)));
        assert_eq!(code, [w], "{w:?}");
    }
    assert_eq!(code(""), "(empty)");
    assert!(code(&"x".repeat(500)).ends_with("…`"));
}
