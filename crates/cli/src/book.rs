//! The commands as a person looks for them: by task, each with an example. `--help`, the completion of the
//! shells and the man pages are all made from here.
use crate::Cli;
use clap::{Command, CommandFactory};
use std::fmt::Write as _;

/// Commands in the order of the help. A test sees to it that every one of them is in one group.
const GROUPS: &[(&str, &[&str])] = &[
    ("Files, without an installation", &["init", "check", "explain", "schema", "fmt", "id"]),
    ("On this computer", &["dev"]),
    (
        "Change what runs",
        &[
            "plan", "apply", "patch", "env", "sync", "run", "secret", "rollout", "workflow", "operate",
            "undelete",
        ],
    ),
    (
        "Look, and find what is wrong",
        &["status", "get", "why", "logs", "exec", "connect", "history", "alert"],
    ),
    ("Decide", &["operations", "approve", "answer", "claim", "cancel", "sign", "approver"]),
    (
        "People and rights",
        &["signin", "key", "ui", "person", "role", "share", "limit", "identity", "authority", "source", "ci"],
    ),
    (
        "Machines",
        &[
            "setup",
            "node",
            "member",
            "storage",
            "updates",
            "release",
            "upgrade",
            "backup",
            "backup-server",
            "doctor",
            "store",
            "uninstall",
        ],
    ),
    ("Clouds", &["cloud", "import"]),
    ("This program", &["completion", "man", "help"]),
];

/// `kermanich` is left out. A test parses every line.
const EXAMPLES: &[(&str, &[&str])] = &[
    (
        "init",
        &[
            "init shop --starter service --name shop --host shop.example.com",
            "init shop --starter database --name shop",
        ],
    ),
    ("check", &["check", "check targets/dev", "check --strict --format sarif --output check.sarif"]),
    ("explain", &["explain", "explain Service", "explain Service.rollout"]),
    ("schema", &["schema", "schema --check", "schema --print Service"]),
    ("fmt", &["fmt targets", "fmt targets --check"]),
    ("id", &["id"]),
    (
        "dev up",
        &["dev up targets/dev", "dev up targets/dev --follow --image registry.example.com/shop=shop:dev"],
    ),
    ("dev status", &["dev status"]),
    ("dev trust", &["dev trust", "dev trust --remove"]),
    ("dev reset", &["dev reset"]),
    ("dev upgrade", &["dev upgrade"]),
    ("dev down", &["dev down"]),
    ("dev remove", &["dev remove"]),
    (
        "plan",
        &["plan targets/dev", "plan targets/dev --json", "plan targets/dev targets/live --format markdown"],
    ),
    ("apply", &["apply targets/dev", "apply targets/dev --expect 3f2a77ab"]),
    (
        "patch",
        &[
            "patch Service/shop copies=3 --for 30m",
            "patch Service/shop env.LOG_LEVEL=debug --plan",
            "patch --from targets/dev",
            "patch --from targets/dev --namespace /test/shop-3",
        ],
    ),
    ("patch list", &["patch list", "patch list --json"]),
    ("patch drop", &["patch drop", "patch drop 3 --namespace /shop"]),
    (
        "env capture",
        &[
            "env capture /test/shop --name seeded --plan",
            "env capture /test/shop --name seeded --without Volume/photos",
        ],
    ),
    ("env captures", &["env captures", "env captures --json"]),
    ("env drop", &["env drop seeded --namespace /test/shop", "env drop /test/shop-3"]),
    ("env take", &["env take shop", "env take shop --for 30m --wait 0"]),
    (
        "env run",
        &[
            "env run shop --connect Service/web -- npm test",
            "env run shop --patch Service/web:copies=2 -- ./test.sh",
        ],
    ),
    ("env give", &["env give /test/shop-3"]),
    ("env renew", &["env renew /test/shop-3 --for 1h"]),
    ("env reset", &["env reset /test/shop-3"]),
    ("env keep", &["env keep /test/shop-3 --why \"bug 812\""]),
    ("env list", &["env list", "env list --json"]),
    ("sync", &["sync", "sync targets/dev"]),
    ("run", &["run Job/report --set day=2027-01-31"]),
    (
        "secret set",
        &[
            "secret set Secret/shop --key password",
            "secret set Secret/shop --key password < password.txt",
            "secret set Secret/shop-tls --file tls.crt=shop.crt --file tls.key=shop.key",
        ],
    ),
    ("rollout back", &["rollout back Service/shop --reason \"orders fail\""]),
    ("rollout retry", &["rollout retry Service/shop"]),
    ("rollout skip", &["rollout skip Service/shop --reason \"nobody calls it at night\""]),
    ("workflow run", &["workflow run Workflow/release --set version=1.2"]),
    ("workflow runs", &["workflow runs", "workflow runs Workflow/release"]),
    ("operate", &["operate Postgres/shop rotate"]),
    ("undelete", &["undelete Postgres/shop"]),
    ("status", &["status", "status --json", "status aws"]),
    ("get", &["get", "get Service", "get Service/shop", "get Service/shop -o yaml"]),
    ("why", &["why Service/shop", "why Service/shop --to Postgres/shop"]),
    ("logs", &["logs Service/shop", "logs Service/shop --follow"]),
    ("connect", &["connect Postgres/shop", "connect Service/shop --port 80 --local 8080 --for 1h"]),
    ("exec", &["exec Service/shop -- ls /", "exec -it Service/shop -- sh"]),
    ("history", &["history Service/shop"]),
    ("alert list", &["alert list"]),
    ("alert quiet", &["alert quiet --for 2h --why \"new disks\""]),
    ("alert loud", &["alert loud"]),
    ("alert test", &["alert test"]),
    ("operations", &["operations", "operations --all"]),
    ("approve", &["approve op-7f3a"]),
    ("answer", &["answer op-7f3a", "answer op-7f3a yes"]),
    (
        "claim",
        &[
            "claim pause Service/shop --for 2h --reason \"looking at it\"",
            "claim scale Service/shop --copies 10 --for 8h",
        ],
    ),
    ("cancel", &["cancel op-7f3a"]),
    ("sign", &["sign <content>"]),
    ("approver list", &["approver list"]),
    ("approver add", &["approver add kim id_ed25519_sk.pub", "approver add kim id_ed25519_sk.pub -n /shop"]),
    ("approver remove", &["approver remove kim"]),
    ("signin", &["signin", "signin --out"]),
    ("key new", &["key new"]),
    ("key add", &["key add kim <key>"]),
    ("key use", &["key use <token>"]),
    ("key administrator", &["key administrator /media/usb/administrator"]),
    ("key list", &["key list"]),
    ("key remove", &["key remove <fingerprint>"]),
    ("ui", &["ui", "ui --end"]),
    ("person list", &["person list"]),
    ("person accept", &["person accept <code> --as kim"]),
    ("person block", &["person block kim"]),
    ("person unblock", &["person unblock kim"]),
    ("person remove", &["person remove kim"]),
    (
        "person provider",
        &[
            "person provider --issuer https://accounts.google.com --client <id> --secret Secret/signin --console https://console.example.com --require hd=example.com",
        ],
    ),
    ("person no-provider", &["person no-provider"]),
    ("role list", &["role list"]),
    (
        "role grant",
        &[
            "role grant kim owner --keep",
            "role grant kim developer -n /shop",
            "role grant group:operators operator",
        ],
    ),
    ("role revoke", &["role revoke kim -n /shop"]),
    ("share list", &["share list"]),
    ("share zone", &["share zone example.com /shop"]),
    ("share account", &["share account 123456789012 /shop --manage"]),
    ("limit list", &["limit list", "limit list /shop"]),
    ("limit set", &["limit set /shop --cpu 8 --memory 16Gi", "limit set /shop --cpu none"]),
    ("limit remove", &["limit remove /shop"]),
    ("authority list", &["authority list"]),
    ("authority root", &["authority root", "authority root 2"]),
    ("authority new", &["authority new", "authority new --only example.com"]),
    ("authority use", &["authority use 2"]),
    ("identity issuer", &["identity issuer https://id.example.com"]),
    ("identity files", &["identity files public"]),
    ("identity new-key", &["identity new-key"]),
    ("identity use-key", &["identity use-key 2"]),
    ("identity drop-keys", &["identity drop-keys"]),
    ("ci allow", &["ci allow shop --github acme/shop --event pull_request --branch main --namespace /shop"]),
    ("ci list", &["ci list"]),
    ("ci forget", &["ci forget shop"]),
    ("ci login", &["ci login --server <server> --rule shop"]),
    (
        "cloud start",
        &[
            "cloud start aws --installation prod --region eu-central-1 --ssh-key ~/.ssh/id_ed25519.pub --ssh-from 192.0.2.7/32",
        ],
    ),
    (
        "cloud connect",
        &[
            "cloud connect aws --account 123456789012 --region eu-central-1",
            "cloud connect aws --account 123456789012 --region eu-central-1 --write --from targets/prod",
        ],
    ),
    ("cloud disconnect", &["cloud disconnect aws --account 123456789012 --region eu-central-1"]),
    ("cloud left", &["cloud left aws --account 123456789012 --region eu-central-1"]),
    ("cloud price", &["cloud price targets/prod"]),
    ("cloud costs", &["cloud costs --days 7"]),
    ("source accept", &["source accept <commit> --target targets/dev"]),
    (
        "setup",
        &[
            "setup --installation home --source https://git.example.com/shop.git",
            "setup --join <token>",
            "setup --image",
        ],
    ),
    ("node list", &["node list"]),
    ("node health", &["node health", "node health m2"]),
    ("node add", &["node add m2 --zone rack-1 --label disk=fast"]),
    ("node close", &["node close m2 --why \"will be sold\""]),
    ("node open", &["node open m2"]),
    ("node replace-key", &["node replace-key m2"]),
    ("node accept", &["node accept m2 K7QM-2XWD-9R4T-HB3C"]),
    ("node label", &["node label m2 zone=a disk-"]),
    ("node drain", &["node drain m2 --why \"new memory\" --wait"]),
    ("node undrain", &["node undrain m2"]),
    (
        "node confirm-dead",
        &["node confirm-dead m2", "node confirm-dead m2 --boot <boot> --why \"unplugged it\""],
    ),
    ("node power list", &["node power list"]),
    ("node power set", &["node power set m2 --address https://192.0.2.21 --secret Secret/bmc-m2"]),
    ("node power check", &["node power check m2"]),
    ("node power forget", &["node power forget m2"]),
    ("node power on", &["node power on m2 --why \"repaired\""]),
    ("node remove", &["node remove m2"]),
    ("member list", &["member list"]),
    ("member add", &["member add m2"]),
    ("member accept", &["member accept m2 K7QM-2XWD-9R4T-HB3C"]),
    ("member leave", &["member leave"]),
    ("member alone", &["member alone"]),
    ("member kit", &["member kit kit"]),
    ("member retire", &["member retire m2", "member retire m4 m5"]),
    ("member check", &["member check"]),
    (
        "member hand-over",
        &["member hand-over", "member hand-over --to m2 --plan", "member hand-over --to m2"],
    ),
    ("storage ceph list", &["storage ceph list"]),
    (
        "storage ceph set",
        &[
            "storage ceph set main --monitors 192.0.2.1,192.0.2.2,192.0.2.3 --fsid <fsid> --pool volumes --secret Secret/ceph",
        ],
    ),
    ("storage ceph forget", &["storage ceph forget main"]),
    ("updates list", &["updates list"]),
    ("updates start", &["updates start"]),
    ("updates stop", &["updates stop --why \"the shop is slow\""]),
    ("release list", &["release list"]),
    (
        "release get",
        &[
            "release get --to releases",
            "release get 0.2.0 --for linux-amd64 --to releases",
            "release get --to releases --registry registry.example.com/docker-hub",
        ],
    ),
    ("release check", &["release check releases/v0.2.0"]),
    ("uninstall", &["uninstall --plan", "uninstall"]),
    ("upgrade back", &["upgrade back"]),
    ("upgrade finish", &["upgrade finish"]),
    ("upgrade pack", &["upgrade pack release"]),
    ("backup setup", &["backup setup --to s3://backups.example.com/home --region eu-north-1"]),
    ("backup now", &["backup now"]),
    ("backup-server setup", &["backup-server setup --disk /dev/sdb --name backup.example.com"]),
    ("backup-server add", &["backup-server add orders --limit 200Gi --days 14"]),
    ("backup-server login", &["backup-server login orders write"]),
    ("backup-server stop", &["backup-server stop orders"]),
    ("backup-server start", &["backup-server start orders"]),
    ("backup-server keep", &["backup-server keep orders"]),
    (
        "backup-server remove",
        &["backup-server remove orders", "backup-server remove orders --confirm orders"],
    ),
    ("backup-server status", &["backup-server status"]),
    ("backup-server clean", &["backup-server clean"]),
    ("backup list", &["backup list"]),
    ("backup check", &["backup check", "backup check Volume/uploads -n /shop"]),
    ("backup key", &["backup key Volume/uploads -n /shop --to /root/uploads-backup"]),
    ("backup adopt", &["backup adopt /shop --why \"the same team made it again\""]),
    ("backup forget-old", &["backup forget-old"]),
    ("backup release", &["backup release --why \"both are unplugged\" --dead m1,m2"]),
    ("doctor", &["doctor", "doctor aws"]),
    ("store recover", &["store recover"]),
    ("store skip", &["store skip 4711"]),
    (
        "import",
        &[
            "import aws --account 123456789012 --region eu-north-1 --to targets/aws",
            "import aws --account 123456789012 --region eu-north-1 --to targets/shop --terraform state.json",
        ],
    ),
    ("completion", &["completion bash", "completion zsh"]),
    ("man", &["man ~/.local/share/man/man1"]),
    // Commands that also do something without a word after them.
    ("alert", &["alert", "alert quiet --for 2h --why \"new disks\""]),
    ("updates", &["updates", "updates start"]),
    ("identity", &["identity", "identity issuer https://id.example.com"]),
    ("upgrade", &["upgrade --from release --plan", "upgrade --from release"]),
];

/// What an option or a word of a command means, where the code beside it does not say it. `*`: in every command.
/// First the ones of a single command, because the first that fits counts.
const TEXTS: &[(&str, &str, &str)] = &[
    ("sync", "target", "Only this one, such as targets/dev. Without it: all."),
    ("explain", "path", "A kind or a field, such as Service or Service.spec.copies. Without it: all kinds."),
    ("history", "limit", "So many entries, the newest."),
    ("logs", "tail", "So many of the last lines of each copy."),
    ("logs", "follow", "Go on with new lines until Ctrl-C, also of copies that start later."),
    ("exec", "copy", "ID of one copy, from `kermanich get`. Without it: one that works."),
    ("exec", "command", "The command and its words, after `--`."),
    ("run", "set", "A parameter of the job. Can be repeated."),
    ("workflow run", "set", "A parameter of the run. Can be repeated."),
    ("workflow runs", "object", "Such as Workflow/release. Without it: of all."),
    ("secret set", "keys", "Name of a value in the Secret. Can be repeated."),
    ("approve", "operations", "IDs from `kermanich operations`."),
    ("sign", "key", "Your key. Without it: ~/.ssh/id_ed25519_sk."),
    ("operations", "id", "Only this one, with everything about it."),
    ("cancel", "id", "From `kermanich operations`."),
    ("answer", "question", "Its ID, from `kermanich operations`."),
    ("answer", "choice", "One of the answers that the question offers."),
    ("operate", "operation", "What to do, such as `rotate`."),
    ("source accept", "commit", "The commit that counts from now on."),
    ("approver", "name", "How the approver is called here."),
    ("node replace-key", "name", "The machine that lost its keys."),
    ("node label", "labels", "Such as zone=a, or `zone-` to remove it. Without any: show them."),
    ("node confirm-dead", "name", "The machine that never comes back as it was."),
    ("node remove", "name", "A machine that runs nothing any more."),
    ("storage ceph set", "pool", "The pool in which the volumes are made."),
    ("storage ceph forget", "name", "Name of the cluster here, such as main."),
    ("member kit", "file", "A new file, best on a disk that you take away."),
    ("share zone", "name", "The zone, such as corp.example."),
    ("share account", "id", "The number of the account."),
    ("share", "namespace", "This one, and everything below it."),
    ("share", "remove", "Take it back."),
    ("limit list", "namespace", "Such as /shop. Without it: all limits."),
    ("limit set", "copies", "So many copies together, such as 20."),
    ("alert quiet", "time", "So long, such as 30m or 2h. At most 30 days."),
    ("alert loud", "alert", "As `kermanich alert` shows it. Without it: every quiet time."),
    ("identity issuer", "address", "With https://. The files of `identity files` lie below it."),
    ("identity files", "folder", "Where to write them. A web host gets all that is in it."),
    ("identity use-key", "version", "Its number, from `kermanich identity`."),
    ("key add", "key", "What that person's computer shows: 64 digits from 0 to f."),
    ("key use", "token", "The whole word that `key add` has printed."),
    ("key administrator", "folder", "A folder that does not exist yet."),
    ("key remove", "fingerprint", "From `kermanich key list`."),
    ("ci allow", "environment", "Only jobs of this environment, such as production."),
    ("ci forget", "name", "The rule, from `kermanich ci list`."),
    ("person accept", "code", "What the console shows to whoever signed in for the first time."),
    ("person provider", "key", "The value in that Secret which holds it."),
    ("person", "name", "As `kermanich person list` shows them."),
    ("role", "person", "Name of a person, or `group:` and a name of the provider."),
    ("role", "namespace", "In this one, and in everything below it."),
    ("store skip", "number", "The revision, from the message with which the core stopped."),
    ("release", "mirror", "Address of a copy of the releases, instead of the one at GitHub."),
    ("cloud start", "processor", "Processor of the machines, arm64 or amd64."),
    ("plan", "format", "How to write it down."),
    ("get", "output", "Everything about it in this form, instead of a table."),
    ("claim", "kind", "What to hold on to."),
    ("ci login", "rule", "Name of the rule, from `kermanich ci allow`."),
    ("fmt", "folder", "A folder or a file."),
    ("apply", "folder", "The target, such as targets/dev."),
    ("release check", "folder", "A folder that `release get` has made."),
    ("upgrade pack", "folder", "The folder with the programs."),
    ("*", "json", "For programs instead of people."),
    ("*", "container", "Container of the copy, if it has several."),
    ("*", "account", "The number of the account."),
    ("*", "region", "Such as eu-central-1."),
    ("*", "yes", "Do not ask."),
    ("*", "why", "The reason, for whoever reads the history later."),
    ("*", "reason", "The reason, for whoever reads the history later."),
    ("*", "person", "How the person is called here."),
    ("*", "name", "Name of the machine."),
    ("*", "namespace", "Such as /shop."),
];
fn text_of(path: &str, id: &str) -> Option<&'static str> {
    let fits =
        |of: &str| of == "*" || path == of || path.strip_prefix(of).is_some_and(|r| r.starts_with(' '));
    TEXTS.iter().find(|t| t.1 == id && fits(t.0)).map(|t| t.2)
}
fn examples(path: &str) -> &'static [&'static str] {
    EXAMPLES.iter().find(|e| e.0 == path).map_or(&[], |e| e.1)
}
/// First sentence of the description, as the lists show it.
pub fn about(c: &Command) -> String {
    let t = c.get_about().map(|a| a.to_string()).unwrap_or_default();
    t.lines().next().unwrap_or("").trim_end_matches('.').to_owned()
}
/// The whole command line, with groups and examples.
pub fn command() -> Command {
    let c = dress(Cli::command(), "");
    let by_name = |n: &str| match n {
        "help" => "More about one command, such as `kermanich help plan`".into(),
        n => c.find_subcommand(n).map(about).unwrap_or_default(),
    };
    let wide = GROUPS.iter().flat_map(|g| g.1).map(|n| n.len()).max().unwrap_or(0);
    let mut t = String::from("{about}\n\nUsage: kermanich <COMMAND> [OPTIONS]\n");
    for (title, names) in GROUPS {
        let _ = write!(t, "\n{title}:\n");
        for n in *names {
            let _ = writeln!(t, "  {n:wide$}  {}", by_name(n));
        }
    }
    t += "\nOptions:\n{options}\n\nA new repository: kermanich init. An installation elsewhere: kermanich key use <TOKEN>\n";
    c.help_template(t)
}
fn dress(mut c: Command, path: &str) -> Command {
    let names: Vec<String> = c.get_subcommands().map(|s| s.get_name().to_owned()).collect();
    for n in names {
        let below = if path.is_empty() { n.clone() } else { format!("{path} {n}") };
        c = c.mut_subcommand(n, |s| dress(s, &below));
    }
    // All of them in one go: `mut_arg` moves the one that it changes to the end, and then words change places.
    c = c.mut_args(|a| match text_of(path, a.get_id().as_str()) {
        Some(t) if a.get_help().is_none() => a.help(t),
        _ => a,
    });
    match examples(path) {
        [] => c,
        all => {
            let lines: String = all.iter().map(|e| format!("\n  kermanich {e}")).collect();
            c.after_help(format!("Examples:{lines}"))
        }
    }
}
/// Every command that somebody can see, with the words that lead to it.
pub fn all(c: &Command) -> Vec<(String, &Command)> {
    fn below<'a>(c: &'a Command, path: &str, to: &mut Vec<(String, &'a Command)>) {
        for s in c.get_subcommands().filter(|s| !s.is_hide_set() && s.get_name() != "help") {
            let p =
                if path.is_empty() { s.get_name().to_owned() } else { format!("{path} {}", s.get_name()) };
            to.push((p.clone(), s));
            below(s, &p, to);
        }
    }
    let mut to = vec![];
    below(c, "", &mut to);
    to
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn every_command_has_a_place_a_description_and_an_example() {
        let c = command();
        let grouped: Vec<&str> = GROUPS.iter().flat_map(|g| g.1.iter().copied()).collect();
        let known: BTreeSet<&str> =
            c.get_subcommands().filter(|s| !s.is_hide_set()).map(|s| s.get_name()).chain(["help"]).collect();
        assert_eq!(grouped.iter().copied().collect::<BTreeSet<_>>(), known);
        assert_eq!(grouped.len(), known.len(), "a command is in two groups");
        let mut wrong = vec![];
        let every = all(&c);
        for (path, s) in &every {
            let about = about(s);
            if about.is_empty() {
                wrong.push(format!("{path}: no description"));
            }
            // The list of `--help` stays readable on a terminal with 80 columns.
            if !path.contains(' ') && about.chars().count() > 66 {
                wrong.push(format!("{path}: longer than 66: {about}"));
            }
            if s.get_subcommands().next().is_none() && examples(path).is_empty() {
                wrong.push(format!("{path}: no example"));
            }
        }
        // Nobody has to guess what an option does, on the screen or in the reference.
        for (path, s) in &every {
            for a in s.get_arguments().filter(|a| !a.is_hide_set() && a.get_id() != "help") {
                if a.get_help().is_none_or(|h| h.to_string().trim().is_empty()) {
                    wrong.push(format!("{path}: nothing says what `{}` means", a.get_id()));
                }
            }
        }
        for (path, id, _) in TEXTS {
            let there = |(p, s): &(String, &Command)| {
                text_of(p, id).is_some()
                    && (*path == "*" || p.starts_with(path))
                    && s.get_arguments().any(|a| a.get_id() == id)
            };
            if !every.iter().any(there) {
                wrong.push(format!("{path}: a text for `{id}`, which is not there"));
            }
        }
        for (path, _) in EXAMPLES {
            if !every.iter().any(|(p, _)| p == path) {
                wrong.push(format!("{path}: an example of no command"));
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    #[test]
    fn every_example_is_a_command() {
        for (path, lines) in EXAMPLES {
            for l in *lines {
                let words = crate::complete::split(l.split(" < ").next().unwrap()).0;
                assert!(l.starts_with(path.split(' ').next().unwrap()), "{path}: {l}");
                let all = std::iter::once("kermanich".to_owned()).chain(words);
                if let Err(e) = command().try_get_matches_from(all) {
                    panic!("kermanich {l}: {e}");
                }
            }
        }
    }

    #[test]
    fn help_shows_groups_and_nothing_hidden() {
        let t = command().render_help().to_string();
        assert!(t.contains("\nMachines:\n  setup "), "{t}");
        assert!(t.contains("--json") && !t.contains("__complete") && !t.contains("rotate-audit"), "{t}");
        assert!(t.lines().all(|l| l.chars().count() <= 100), "{t}");
        let mut c = command();
        let one = c.find_subcommand_mut("node").unwrap().find_subcommand_mut("drain").unwrap();
        let t = one.render_help().to_string();
        assert!(t.contains("Examples:\n  kermanich node drain m2"), "{t}");
    }
}
