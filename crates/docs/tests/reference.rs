//! Pages of the reference that people write, compared with the code: a name without a word about it is a fault.
use kermanich_docs::folder;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

fn page(name: &str) -> String {
    fs::read_to_string(folder().join(name)).unwrap()
}
/// The Rust files of our programs, without their tests and simulators. The other repositories lie beside this one.
fn sources() -> BTreeMap<PathBuf, String> {
    fn walk(d: &Path, out: &mut BTreeMap<PathBuf, String>) {
        for e in fs::read_dir(d).into_iter().flatten().flatten() {
            let (p, name) = (e.path(), e.file_name().to_string_lossy().into_owned());
            let left_out =
                ["target", "tests", "sim", "test-core", "trial", "docs", "conform", "empty", "importer"];
            if p.is_dir() && !left_out.contains(&name.as_str()) {
                walk(&p, out);
            } else if name.ends_with(".rs")
                && !["sim.rs", "tests.rs", "copy_tests.rs"].contains(&name.as_str())
            {
                let t = fs::read_to_string(&p).unwrap();
                // A module of tests at the end, and not `mod sim;` at the top.
                let tests = |at: &usize| t[at + 13..].lines().next().is_some_and(|l| l.ends_with('{'));
                let end = t.match_indices("#[cfg(test)]\nmod ").map(|x| x.0).find(tests).unwrap_or(t.len());
                out.insert(p, t[..end].to_owned());
            }
        }
    }
    let core = folder().join("..");
    let mut out = BTreeMap::new();
    for r in ["crates", "../sdk/crates", "../node/crates", "../postgres/src", "../aws/crates", "../ui/crates"]
    {
        walk(&core.join(r), &mut out);
    }
    assert!(out.len() > 100, "{}", out.len());
    out
}
/// The text at the beginning of `t`, if a text begins there.
fn literal(t: &str) -> Option<&str> {
    t.trim_start().strip_prefix('"')?.split('"').next()
}
fn is_name(n: &str) -> bool {
    n.starts_with(|c: char| c.is_ascii_uppercase())
        && n.chars().all(|c| c.is_ascii_alphanumeric())
        && n.chars().any(|c| c.is_ascii_lowercase())
}
/// Everything in backquotes in the first column of the tables.
fn named(page: &str) -> BTreeSet<String> {
    let rows = page.lines().filter(|l| l.starts_with("| `"));
    let first = rows.filter_map(|l| l.split(" | ").next());
    first.flat_map(|c| c.split('`').skip(1).step_by(2).map(str::to_owned).collect::<Vec<_>>()).collect()
}

#[test]
fn docs_name_every_fault() {
    let mut there = BTreeMap::new();
    for (file, t) in sources() {
        for call in ["Fault::new(", "refused(", "wrong(", "bad("] {
            for (at, _) in t.match_indices(call) {
                if let Some(n) = literal(&t[at + call.len()..]).filter(|n| is_name(n)) {
                    there.entry(n.to_owned()).or_insert_with(|| file.clone());
                }
            }
        }
        // What the agent says about a copy is a pair: the name, and the sentence.
        // By the repository: the folder around all of them may be called `node` too.
        if file.starts_with(folder().join("../../node/crates")) {
            for (at, _) in t.match_indices("(\"") {
                let n = literal(&t[at + 1..]).unwrap_or_default();
                let after =
                    t[at + 2 + n.len()..].trim_start_matches(['"', ' ']).trim_start_matches(".into()");
                let pair = [", e)", ", format!(", ", \"", ", text)"].iter().any(|p| after.starts_with(p));
                if is_name(n) && pair && n.chars().filter(|c| c.is_ascii_uppercase()).count() > 1 {
                    there.entry(n.to_owned()).or_insert_with(|| file.clone());
                }
            }
        }
    }
    let page = named(&page("reference/faults.md"));
    let missing: Vec<_> = there.iter().filter(|(n, _)| !page.contains(*n)).collect();
    assert!(missing.is_empty(), "docs/reference/faults.md does not explain {missing:#?}");
    // The other way round: a name that nothing says any more.
    let all: String = sources().into_values().collect();
    let gone: Vec<_> = page.iter().filter(|n| !all.contains(&format!("\"{n}\""))).collect();
    assert!(gone.is_empty(), "docs/reference/faults.md explains {gone:?}, which nothing says");
}
#[test]
fn docs_name_everything_in_the_history() {
    let page = page("reference/audit.md");
    let mut missing = vec![];
    for (file, t) in sources() {
        for (at, _) in t.match_indices("tx.audit(") {
            // The words are the second thing. Those that are put together are not looked at.
            let rest = &t[at + "tx.audit(".len()..];
            let Some(what) = rest.split_once(", ").and_then(|r| literal(r.1)) else { continue };
            if !page.contains(&format!("`{what}`")) {
                missing.push(format!("{what} ({})", file.display()));
            }
        }
    }
    assert!(missing.is_empty(), "docs/reference/audit.md does not name {missing:#?}");
}
#[test]
fn docs_of_types_of_aws_name_those_we_looked_at() {
    let Ok(depth) = fs::read_to_string(folder().join("../../aws/depth.yaml")) else { return };
    let types: Vec<&str> =
        depth.lines().filter(|l| l.starts_with("AWS::")).filter_map(|l| l.split(": ").next()).collect();
    let page = page("reference/aws-types.md");
    assert!(page.contains(&format!("| {} |", types.len())), "{}", types.len());
    let missing: Vec<_> =
        types.iter().filter(|t| !page.contains(&format!("`{}`", t.trim_end_matches(':')))).collect();
    assert!(missing.is_empty(), "docs/reference/aws-types.md does not name {missing:?}");
}

/// What somebody types for it. Empty: no command of its own, and the text beside it says who asks.
const COMMANDS: &[(&str, &str)] = &[
    ("Status", "status"),
    ("Get", "get <object>"),
    ("Copies", "get <object>"),
    ("Why", "why"),
    ("Reach", "why --to"),
    ("History", "history"),
    ("Logs", "logs"),
    ("Runs", "get <object>"),
    ("Rollouts", ""),
    ("Network", ""),
    ("Versions", ""),
    ("Pulls", ""),
    ("Machine", ""),
    ("Usage", ""),
    ("WorkflowRuns", "workflow runs"),
    ("Operation", "approve --print"),
    ("Approval", "approve --print"),
    ("Watch", ""),
    ("Activity", ""),
    ("Source", ""),
    ("Commits", ""),
    ("Operations", "operations"),
    ("Approvers", "approver list"),
    ("Run", "run"),
    ("Undelete", "undelete"),
    ("StartWorkflow", "workflow run"),
    ("SetSecret", "secret set"),
    ("Operate", "operate"),
    ("Claim", "claim"),
    ("Rollout", "rollout back|retry|skip"),
    ("Allow", ""),
    ("Answer", "answer"),
    ("Cancel", "cancel"),
    ("Approve", "approve"),
    ("Cloud", "cloud, import"),
    ("Connect", "connect"),
    ("Exec", "exec"),
    ("AcceptHistory", "source accept"),
    ("AddApprover", "approver add"),
    ("RemoveApprover", "approver remove"),
    ("As", ""),
    ("AsSignedIn", ""),
    ("Limits", "limit list"),
    ("SetLimit", "limit set|remove"),
    ("Authorities", "authority list|root"),
    ("NewAuthority", "authority new"),
    ("UseAuthority", "authority use"),
    ("Nodes", "node list"),
    ("Alerts", "alert list"),
    ("Health", "node health"),
    ("Updates", "updates list"),
    ("Power", "node power list"),
    ("Ceph", "storage ceph list"),
    ("Issuer", "identity issuer"),
    ("Members", "member list"),
    ("Asking", ""),
    ("AboutNode", ""),
    ("Content", "member check"),
    ("Format", ""),
    ("Grants", "role list"),
    ("Shares", "share list"),
    ("Keys", "key list"),
    ("Drain", "node drain"),
    ("Undrain", "node undrain"),
    ("CloseNode", "node close"),
    ("OpenNode", "node open"),
    ("QuietAlerts", "alert quiet|loud"),
    ("TestAlerts", "alert test"),
    ("StartUpdates", "updates start"),
    ("StopUpdates", "updates stop"),
    ("CheckPower", "node power check"),
    ("SwitchOn", "node power on"),
    ("HandOver", "member hand-over"),
    ("HandOverTo", "member hand-over --to"),
    ("AddNode", "node add"),
    ("ReplaceKey", "node replace-key"),
    ("AcceptNode", "node accept"),
    ("Label", "node label"),
    ("ConfirmDead", "node confirm-dead"),
    ("RemoveNode", "node remove"),
    ("SetPower", "node power set|forget"),
    ("SetCeph", "storage ceph set|forget"),
    ("AddMember", "member add"),
    ("AcceptMember", "member accept"),
    ("RetireMember", "member retire"),
    ("RetireMembers", "member retire"),
    ("RaiseFormat", "upgrade finish"),
    ("Grant", "role grant"),
    ("GrantFirst", "role grant"),
    ("Ungrant", "role revoke"),
    ("AddKey", "key add"),
    ("RemoveKey", "key remove"),
    ("Share", "share zone|account"),
    ("ShareFirst", "share zone|account"),
    ("Unshare", "share zone|account"),
    ("UnshareInUse", "share zone|account"),
    ("SaveStore", "backup now"),
    ("BackedUp", ""),
    ("WentAlone", ""),
    ("WithoutBackup", ""),
    ("BackupChore", ""),
    ("BackupChoreDone", ""),
    ("SetIssuer", "identity issuer <address>"),
    ("NewIssuerKey", "identity new-key"),
    ("UseIssuerKey", "identity use-key"),
    ("DropIssuerKeys", "identity drop-keys"),
    ("People", "person list"),
    ("CiRules", "ci list"),
    ("CiAllow", "ci allow"),
    ("CiForget", "ci forget"),
    ("SetProvider", "person provider|no-provider"),
    ("ChangePerson", "person accept|block|unblock|remove"),
    ("AdoptBackups", "backup adopt"),
    ("CheckBackups", "backup check"),
    ("BackupKeys", "backup key"),
    ("BackupsIn", "backup forget-old"),
    ("Release", "backup release"),
];
/// Who may do what, read from the function that decides: `needs` in `control/src/people.rs`.
#[test]
fn docs_of_the_roles_are_those_of_the_code() {
    let code = fs::read_to_string(folder().join("../crates/control/src/people.rs")).unwrap();
    let from = code.find("Some(match q {").expect("the function `needs`");
    let to = from + code[from..].find("pub fn check(").unwrap();
    let body: String = code[from..to].lines().filter(|l| !l.trim_start().starts_with("//")).collect();
    let ids = |t: &str| {
        let all = t.split("Request::").skip(1).chain(t.split("Question::").skip(1));
        let word = |t: &str| t.split(|c: char| !c.is_alphanumeric()).next().unwrap_or_default().to_owned();
        all.map(word).filter(|w| !["Cluster", "Look"].contains(&w.as_str())).collect::<Vec<_>>()
    };
    let mut rows: BTreeMap<(usize, &str), BTreeSet<String>> = BTreeMap::new();
    let mut before = vec![];
    for part in body.split("=>") {
        let end = [part.find("Request::"), part.find("Question::")].into_iter().flatten().min();
        let answer = &part[..end.unwrap_or(part.len())];
        let role = ["Viewer", "Developer", "Operator", "Owner"].iter().position(|r| answer.contains(r));
        for id in std::mem::take(&mut before) {
            // `None`: whoever answers looks itself. The text of the page says how.
            let Some(role) = role else { continue };
            let command = COMMANDS.iter().find(|c| c.0 == id);
            let command =
                command.unwrap_or_else(|| panic!("which command is `{id}`? Write it into COMMANDS")).1;
            let place = if answer.contains("root()") { "`/`" } else { "that of the object" };
            // Only to see which accounts there are.
            let command = if id == "Cloud" && role == 0 { "cloud" } else { command };
            for c in command.split(", ").filter(|c| !c.is_empty()) {
                let (group, last) = c.rsplit_once(' ').unwrap_or(("", c));
                let each = last.split('|').map(|l| format!("{group} {l}").trim().to_owned());
                rows.entry((role, place)).or_default().extend(each);
            }
        }
        before = ids(part);
    }
    assert!(rows.values().map(BTreeSet::len).sum::<usize>() > 60, "{rows:#?}");
    let mut t = String::from(include_str!("roles.md"));
    for ((role, place), commands) in &rows {
        let role = ["viewer", "developer", "operator", "owner"][*role];
        let all: Vec<_> = commands.iter().map(|c| format!("`{c}`")).collect();
        t += &format!("| `{role}` | {place} | {} |\n", all.join(", "));
    }
    kermanich_docs::keep("reference/roles.md", &t).unwrap_or_else(|e| panic!("{e}"));
}

/// What promises protection or a limit. For these somebody has to name a test.
const PROMISES: &[&str] = &[
    "NetworkPolicy.",
    "Secret.access",
    "Secret.loginAt",
    "Secret.onLoss",
    "Secret.keepFor",
    "Uses.access",
    "Uses.only",
    "Uses.container",
    "Uses.readOnly",
    "Pod.containers.*.user",
    "Pod.containers.*.relax[].allow",
    "Pod.containers.*.resources.",
    "Pod.containers.*.scratch.*.size",
    "Pod.identity.as",
    "Pod.identity.certificate",
    "Pod.identity.tokens[].audience",
    "Service.requires.",
    "Service.oneVersionOnly",
    "Service.maxDown",
    "Service.rollout.onFailure",
    "StatefulService.maxDown",
    "StatefulService.volumes.*.keepAfterDelete",
    "StatefulService.volumes.*.backup.",
    "StatefulService.volumes.*.snapshots.",
    "Volume.keepAfterDelete",
    "Volume.backup.",
    "Volume.snapshots.",
    "Bucket.versions.",
    "Job.guarantee",
    "Job.overlap",
    "Postgres.access",
    "Postgres.external.tls",
    "Entry.aws.internal",
    "Entry.aws.callers",
    "Entry.aws.machines",
    "Target.retire",
    "Target.aws.manage",
    "Target.aws.drift",
    "TargetSet.groups[].policy",
    "Telemetry.alerts.off",
    "Upkeep.",
];
/// `Entry.allow` was accepted for months, and no code looked at it. So every field that a file may have needs
/// the place that reads it.
#[test]
fn docs_know_who_reads_every_field() {
    use kermanich_docs::kinds;
    let root = folder().join("../..");
    let mut wrong = vec![];
    let mut table: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for l in include_str!("fields.txt").lines().filter(|l| !l.starts_with('#')) {
        let mut c = l.split('|').map(str::trim);
        let field = c.next().unwrap_or_default();
        if table.insert(field, c.collect()).is_some() {
            wrong.push(format!("{field} is there twice"));
        }
    }
    let mut fields = vec![];
    for d in kinds::all() {
        let page = kinds::page(d, None);
        let below = page.split("\n## ").find(|p| p.contains("| Field |")).unwrap_or_default();
        let all: Vec<&str> =
            below.lines().filter(|l| l.starts_with("| `")).filter_map(|l| l.split('`').nth(1)).collect();
        // One that has others below it is read with them.
        let ends = all.iter().filter(|f| {
            !all.iter().any(|g| g.strip_prefix(**f).is_some_and(|r| r.starts_with('.') || r.starts_with('[')))
        });
        fields.extend(ends.map(|f| format!("{}.{f}", d.kind())));
    }
    assert!(fields.len() > 250, "{}", fields.len());
    for f in &fields {
        let promise = PROMISES.iter().any(|p| f.starts_with(p));
        match table.remove(f.as_str()).as_deref() {
            None => {
                wrong.push(format!("{f}: who reads it? Write it into fields.txt, or refuse it with `since`"))
            }
            Some(["people" | "one value"]) => {}
            Some(["no effect"]) => {
                if !kermanich_types::NO_EFFECT.iter().any(|(k, n)| *f == format!("{k}.{n}")) {
                    wrong.push(format!("{f} has no effect and nobody is told: see NO_EFFECT"));
                }
            }
            Some([file, needle, test @ ..]) => {
                let code = fs::read_to_string(root.join(file)).unwrap_or_default();
                let end = code.find("#[cfg(test)]\nmod tests {").unwrap_or(code.len());
                if needle.is_empty() || !code[..end].contains(needle) {
                    wrong.push(format!("{f}: `{needle}` does not stand in {file}"));
                }
                match test.first().copied().unwrap_or_default() {
                    "" if promise => wrong.push(format!("{f} promises something. Which test shows it?")),
                    "" => {}
                    t => {
                        let (file, name) = t.split_once("::").unwrap_or((t, ""));
                        let code = fs::read_to_string(root.join(file)).unwrap_or_default();
                        if name.is_empty() || !code.contains(&format!("fn {name}(")) {
                            wrong.push(format!("{f}: there is no test {t}"));
                        }
                    }
                }
            }
            Some(other) => wrong.push(format!("{f}: {other:?}")),
        }
    }
    wrong.extend(table.keys().map(|f| format!("{f} is in fields.txt and is no field that a file may have")));
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// A number on the page of limits, and the line of code that sets it. Whoever changes one meets the other here.
#[test]
fn docs_of_the_limits_are_those_of_the_code() {
    const LIMITS: &[(&str, &str, &str)] = &[
        ("sdk/crates/file/src/yaml.rs", "MAX_FILE: usize = 1 << 20;", "| One file | 1 MiB |"),
        ("sdk/crates/file/src/load.rs", "MAX_TARGET: usize = 10 << 20;", "with its packages | 10 MiB |"),
        ("core/crates/gitsync/src/lib.rs", "MAX_FILES: usize = 10_000;", "| Files in a target | 10,000 |"),
        ("sdk/crates/file/src/parameters.rs", "MAX_COUNT: usize = 100;", "| Parameters of a package | 100."),
        ("sdk/crates/file/src/parameters.rs", "MAX_TEXT: usize = 4096;", "A text has 4,096 bytes"),
        ("sdk/crates/types/definitions/service.yaml", "max: 10000", "| Copies of a `Service` | 10,000 |"),
        ("sdk/crates/types/definitions/stateful-service.yaml", "max: 1000", "`StatefulService` | 1,000 |"),
        ("sdk/crates/types/src/pod.rs", "pod.containers.len() > 20", "| Containers in one copy | 20 |"),
        ("node/crates/node/src/joining.rs", "slots: 252,", "| Copies on one machine | 252"),
        ("node/crates/node/src/unpack.rs", "MAX_BYTES: u64 = 20 << 30;", "| An image, unpacked | 20 GiB,"),
        ("node/crates/node/src/unpack.rs", "MAX_FILES: u64 = 1_000_000;", "1,000,000 files |"),
        ("node/crates/hold/src/logs.rs", "FILE_BYTES: u64 = 16 << 20;", "| 64 MiB for each container |"),
        ("node/crates/hold/src/logs.rs", "FILES: u32 = 4;", "| 64 MiB for each container |"),
        ("core/crates/store/src/net.rs", "only 1, 3 or 5 are allowed", "| Members | 5. One, three or five"),
        ("core/crates/courier/src/lib.rs", "MAX_VALUES: usize = 64 << 10;", "| 64 KiB together |"),
        ("sdk/crates/types/src/workflow.rs", "MAX_STEPS: usize = 200;", "| Steps of a workflow | 200,"),
        ("sdk/crates/types/src/workflow.rs", "MAX_DEPTH: usize = 4;", "At most 4 deep"),
        ("core/crates/control/src/nodes.rs", "(1..=255).map(", "Each needs one of 255 ranges"),
        ("core/crates/control/src/nodes.rs", "TOKEN_MS: u64 = 15 * 60_000;", "new machine | 15 minutes |"),
        ("sdk/crates/types/definitions/node-group.yaml", "max: 50", "| Machines of one `NodeGroup` | 50 |"),
        ("core/crates/control/src/gate.rs", "MAX_DELETES: u64 = 10;", "without a signature | 10,"),
        ("core/crates/control/src/gate.rs", "MAX_SHARE: u64 = 20;", "or a fifth of its objects |"),
        (
            "core/crates/control/src/gate.rs",
            "PERMIT_MS: u64 = 3_600_000;",
            "| A signature | is valid for an hour |",
        ),
        ("core/crates/cli/src/connect.rs", "12 * 3_600_000", "or up to 12 with `--for` |"),
        ("sdk/crates/proto/src/change.rs", "CLAIM_MAX_MS: u64 = 7 * CLAIM_MS;", "`hold` | 7 days."),
        (
            "sdk/crates/proto/src/change.rs",
            "CLAIM_MS: u64 = 24 * 3_600_000;",
            "24 hours if you say nothing |",
        ),
        ("core/crates/control/src/sync.rs", "EVERY_MS: u64 = 30_000;", "| Git is read | every 30 seconds |"),
        ("core/crates/control/src/loss.rs", "SILENT_MS: u64 = 15_000;", "and lost | after 15 and"),
        ("core/crates/control/src/loss.rs", "LOST_MS: u64 = 30_000;", "and 30 seconds,"),
        ("core/crates/control/src/world.rs", ".min(300_000)", "then longer, at most 5 minutes |"),
        (
            "core/crates/control/src/builtin/service.rs",
            "\"rollout.deadline\", 600_000",
            "after 10 minutes, `rollout",
        ),
    ];
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let page = page("reference/limits.md");
    let mut wrong = vec![];
    for (file, code, text) in LIMITS {
        if !fs::read_to_string(root.join(file)).unwrap_or_default().contains(code) {
            wrong.push(format!("{file} does not say `{code}` any more. Is `{text}` still right?"));
        }
        if !page.contains(text) {
            wrong.push(format!("limits.md does not say `{text}`"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Everything that waits for `kermanich upgrade finish` stands in the page for people, from the lists that the core itself
/// goes by. Below a new field there is nothing more to say.
#[test]
fn what_waits_for_the_end_of_an_upgrade_is_named() {
    use kermanich_types::words::{KNOWN, all};
    let known: BTreeSet<&str> = KNOWN.lines().filter_map(|l| l.split_once(" spec ")).map(|x| x.1).collect();
    let above = |w: &str| w.rfind(['.', '=', '!']).map(|i| w[..i].to_owned());
    let new: Vec<String> = all().into_iter().filter(|w| !known.contains(w.as_str())).collect();
    let top = |w: &&String| above(w).is_none_or(|a| known.contains(a.as_str()));
    // Hand rules of `words::refused`: new meanings of old words.
    let more = ["Postgres.class=production", "Volume.from=@backup/", "Domain.certificate"].map(str::to_owned);
    let text = page("operate/upgrade.md");
    let part = text.split("**New things of the release wait until you finish**").nth(1).unwrap();
    let part = part.split("\n## ").next().unwrap();
    // `Kind.field=word` is named by its kind and its last part, both in backquotes in the same line.
    let named = |w: &String| {
        let last = w.rsplit(['.', '=', '!']).next().unwrap();
        let kind = w.split(['.', '!']).next().unwrap();
        let said = |l: &str, x: &str| l.split('`').skip(1).step_by(2).any(|s| s.contains(x));
        // Only the core writes that one, into the key of a backup.
        w == "Secret.loses" || part.lines().any(|l| said(l, kind) && said(l, last))
    };
    let missing: Vec<&String> = new.iter().filter(top).chain(&more).filter(|w| !named(w)).collect();
    assert!(
        missing.is_empty(),
        "say in operate/upgrade.md that these wait for `kermanich upgrade finish`: {missing:?}"
    );
}
