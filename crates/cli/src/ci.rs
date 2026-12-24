//! Jobs of a CI system: who may come, and how such a job comes in.
use crate::{
    Out, ask,
    cluster::cluster,
    remote,
    show::{age, clean, table},
    unexpected, usage,
};
use clap::Subcommand;
use kermanich_proto::{
    Fault,
    ci::{Forge, GITHUB, Rule, RuleView, audience},
    client::{Reply, Request},
    cluster::{ClusterReply, ClusterRequest, Role},
    join::JoinToken,
    signin::{self, Word},
};
use std::{
    io::Write,
    process::{Command, Stdio},
};

#[derive(Subcommand)]
pub enum CiCommand {
    /// Let jobs of one repository plan or test here. Every condition has to be met, and at least one of event, branch and
    /// environment is needed. Prints what goes into the files of the job.
    Allow {
        /// How the rule is called. An existing one is replaced, and jobs that came in through it are out.
        name: String,
        /// The repository at GitHub, such as acme/shop.
        #[arg(long, conflicts_with = "gitlab", required_unless_present = "gitlab")]
        github: Option<String>,
        /// The address of GitLab, such as https://gitlab.com.
        #[arg(long, requires = "project")]
        gitlab: Option<String>,
        /// The project there, such as acme/shop.
        #[arg(long, requires = "gitlab")]
        project: Option<String>,
        /// The number of the repository, when it cannot be asked for because the repository is private.
        #[arg(long)]
        number: Option<u64>,
        /// Such as pull_request, or merge_request_event at GitLab.
        #[arg(long)]
        event: Option<String>,
        /// The whole name. For a pull request: the branch that it wants to go into.
        #[arg(long)]
        branch: Option<String>,
        #[arg(long)]
        environment: Option<String>,
        /// Only for branches that are protected there.
        #[arg(long)]
        protected: bool,
        /// Where files may be planned, or environments taken, with everything below it. Can be repeated.
        #[arg(short, long = "namespace", required = true)]
        namespaces: Vec<String>,
        /// planner: it plans files, and sees nothing else. tester: it takes environments from the pools there, and may do
        /// everything in one as long as it has it. Only in installations for tests.
        #[arg(long, default_value = "planner", value_parser = ["planner", "tester"])]
        role: String,
    },
    /// Which jobs may plan or test here, and when one came last.
    List,
    /// Take the rule away. Jobs that came in through it are out at once.
    Forget { name: String },
    /// In a job: get in with the token that GitHub or GitLab gives to it. After it `kermanich plan` works, or
    /// `kermanich env run`.
    Login {
        /// What `kermanich ci allow` has printed. There is no secret in it.
        #[arg(long, env = "KERMANICH_SERVER")]
        server: String,
        #[arg(long, env = "KERMANICH_RULE")]
        rule: String,
    },
}

pub async fn run(c: CiCommand, json: bool) -> Out {
    let (q, made) = match c {
        CiCommand::Login { server, rule } => return login(&server, &rule, json).await,
        CiCommand::List => (ClusterRequest::CiRules, None),
        CiCommand::Forget { name } => (ClusterRequest::CiForget { name }, None),
        CiCommand::Allow {
            name,
            github,
            gitlab,
            project,
            number,
            event,
            branch,
            environment,
            protected,
            namespaces,
            role,
        } => {
            let role = if role == "tester" { Role::Tester } else { Role::Planner };
            let (forge, issuer, project) = match (github, gitlab, project) {
                (Some(p), ..) => (Forge::GitHub, GITHUB.to_owned(), p),
                (_, Some(g), Some(p)) => (Forge::GitLab, g.trim_end_matches('/').to_owned(), p),
                _ => return Err(usage("which repository? --github acme/shop")),
            };
            let number = match number {
                Some(n) => n,
                None => number_of(forge, &issuer, &project)?,
            };
            let namespaces = namespaces.iter().map(|n| crate::path(n)).collect();
            let r = Rule {
                name: name.clone(),
                forge,
                issuer,
                project,
                number,
                event,
                branch,
                environment,
                protected,
                namespaces,
                role,
            };
            (ClusterRequest::CiAllow(Box::new(r)), Some(name))
        }
    };
    let ClusterReply::CiRules { rules, installation, token } = cluster(q).await? else {
        return Err(unexpected());
    };
    // Its name goes along, because the token of the job is made for it.
    let server = token
        .as_deref()
        .and_then(JoinToken::read)
        .and_then(|t| JoinToken { name: installation, ..t }.write().ok());
    if json {
        let rules = serde_json::to_value(&rules).map_err(|e| usage(e.to_string()))?;
        return Ok((format!("{:#}\n", serde_json::json!({"rules": rules, "server": server})), 0));
    }
    if let Some(r) = made.and_then(|n| rules.iter().find(|r| r.rule.name == n)) {
        return Ok((snippet(&r.rule, server.as_deref()), 0));
    }
    if rules.is_empty() {
        return Ok((
            "No job of CI may come in. `kermanich ci allow --help` says how to change that.\n".into(),
            0,
        ));
    }
    Ok((list(&rules), 0))
}
fn list(rules: &[RuleView]) -> String {
    let mut rows =
        vec![["RULE", "REPOSITORY", "ONLY FOR", "ROLE", "NAMESPACES", "LAST"].map(str::to_owned).to_vec()];
    rows.extend(rules.iter().map(|v| {
        let r = &v.rule;
        let some = |what: &str, t: &Option<String>| t.as_ref().map(|t| format!("{what} {t}"));
        let only = [
            some("event", &r.event),
            some("branch", &r.branch),
            some("environment", &r.environment),
            r.protected.then(|| "protected".into()),
        ];
        let last = if v.last == 0 { "never".into() } else { format!("{} ago: {}", age(v.last), v.last_job) };
        vec![
            clean(&r.name),
            format!("{} ({})", clean(&r.project), r.number),
            clean(&only.into_iter().flatten().collect::<Vec<_>>().join(", ")),
            r.role.name().into(),
            clean(&r.namespaces.join(" ")),
            clean(&last),
        ]
    }));
    table(&rows)
}
/// What goes into the repository. Nothing in it is a secret.
/// A job that tests in an environment of its own.
fn for_tests(r: &Rule, installation: &str, server: &str) -> String {
    let (name, project, port) = (clean(&r.name), clean(&r.project), kermanich_proto::join::CORE_PORT);
    let v = kermanich_proto::version::NAME;
    let at = clean(&r.namespaces.join(", "));
    let end = format!(
        "\n<pool> is one of `kermanich env list` in {at}, and `npm test` stands for your tests.\n\
         The job has to reach the cores on port {port}. None of this is a secret.\n"
    );
    let text = match r.forge {
        Forge::GitHub => format!(
            "Jobs of {project} may test now. In .github/workflows/test.yml:\n\n\
             on:\n  {}:\njobs:\n  test:\n    runs-on: ubuntu-24.04\n    permissions:\n      contents: read\n      id-token: write  # a token that says which job this is\n    steps:\n      - uses: actions/checkout@v7\n      - run: |\n          export KERMANICH_REMOTE=$(mktemp -d)  # the key of this job\n          curl -q -fsSL --proto =https -o $KERMANICH_REMOTE/install.sh https://kermanich.github.io/get/install.sh\n          sh $KERMANICH_REMOTE/install.sh --to $KERMANICH_REMOTE --version {v}\n          export PATH=$KERMANICH_REMOTE:$PATH\n          kermanich ci login --rule {name} --server {server}\n          kermanich env run <pool> -- npm test\n",
            clean(r.event.as_deref().unwrap_or("pull_request")),
        ),
        Forge::GitLab => format!(
            "Jobs of {project} may test now. In .gitlab-ci.yml:\n\n\
             include:\n  - remote: https://kermanich.github.io/get/gitlab/v0.yml\n    inputs:\n      installation: {installation}\n      version: {v}\n      rule: {name}\n      server: {server}\ntest:\n  extends: .kermanich\n  id_tokens:\n    KERMANICH_ID_TOKEN:\n      aud: kermanich:{installation}\n  script:\n    - kermanich ci login\n    - kermanich env run <pool> -- npm test\n"
        ),
    };
    text + &end
}
fn snippet(r: &Rule, server: Option<&str>) -> String {
    let Some(server) = server else {
        return format!(
            "The rule `{}` is there. But no core listens on the network, so no job can reach it.\n",
            clean(&r.name)
        );
    };
    let installation = clean(&JoinToken::read(server).map(|t| t.name).unwrap_or_default());
    let (name, server) = (clean(&r.name), clean(server));
    let v = kermanich_proto::version::NAME;
    if r.role == Role::Tester {
        return for_tests(r, &installation, &server);
    }
    match r.forge {
        Forge::GitHub => format!(
            "Jobs of {} may plan now. In .github/workflows/kermanich.yml:\n\n\
             on:\n  {}:\njobs:\n  plan:\n    runs-on: ubuntu-24.04\n    permissions:\n      contents: read\n      id-token: write       # a token that says which job this is\n      pull-requests: write  # for the comment\n    steps:\n      - uses: actions/checkout@v7\n      - uses: kermanich/action@v0\n        with:\n          version: {v}\n          targets: targets/*\n          rule: {name}\n          server: {server}\n\n\
             The job has to reach the cores on port {}. None of this is a secret.\n",
            clean(&r.project),
            clean(r.event.as_deref().unwrap_or("pull_request")),
            kermanich_proto::join::CORE_PORT,
        ),
        Forge::GitLab => format!(
            "Jobs of {} may plan now. In .gitlab-ci.yml:\n\n\
             include:\n  - remote: https://kermanich.github.io/get/gitlab/v0.yml\n    inputs:\n      installation: {installation}\n      version: {v}\n      targets: targets/*\n      rule: {name}\n      server: {server}\n\n\
             The job has to reach the cores on port {}. None of this is a secret.\n",
            clean(&r.project),
            kermanich_proto::join::CORE_PORT,
        ),
    }
}

/// `head` goes in through standard input, because everybody on the machine sees the arguments of a program.
fn fetch(url: &str, head: &str) -> Result<serde_json::Value, String> {
    // Tests have a forge of their own on this computer.
    let https = if url.starts_with("http://127.0.0.1:") { "=http" } else { "=https" };
    let mut p = Command::new("curl")
        .args(["-q", "-fsSL", "--proto", https, "--proto-redir", https, "--max-time", "30"])
        .args(["--retry", "3", "--max-filesize", "1048576", "-H", "@-", "--", url])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("curl: {e}"))?;
    if let Some(mut i) = p.stdin.take() {
        let _ = writeln!(i, "{head}");
    }
    let o = p.wait_with_output().map_err(|e| format!("curl: {e}"))?;
    if !o.status.success() {
        return Err(String::from_utf8_lossy(&o.stderr).lines().last().unwrap_or("no answer").to_owned());
    }
    serde_json::from_slice(&o.stdout).map_err(|_| "the answer is no JSON".into())
}
/// Everything but letters, digits and `-._~` as `%2F`.
fn escape(t: &str) -> String {
    let plain = |b: u8| b.is_ascii_alphanumeric() || b"-._~".contains(&b);
    t.bytes().map(|b| if plain(b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}
fn number_of(forge: Forge, issuer: &str, project: &str) -> Result<u64, Fault> {
    let good = |p: &str| !p.is_empty() && p != "." && p != "..";
    let parts: Vec<&str> = project.split('/').collect();
    if parts.len() < 2 || !parts.iter().all(|p| good(p)) || forge == Forge::GitHub && parts.len() != 2 {
        return Err(usage("write the repository as acme/shop"));
    }
    let (url, how) = match forge {
        Forge::GitHub => (
            format!("https://api.github.com/repos/{}/{}", escape(parts[0]), escape(parts[1])),
            format!("gh api repos/{project} --jq .id"),
        ),
        Forge::GitLab => (
            format!("{issuer}/api/v4/projects/{}", escape(project)),
            "it is on the first page of the project, under ⋮".to_owned(),
        ),
    };
    let e = match fetch(&url, "accept: application/json") {
        Ok(j) => match j["id"].as_u64() {
            Some(n) => return Ok(n),
            None => "there is no number in the answer".into(),
        },
        Err(e) => e,
    };
    Err(Fault::new("Forge", format!("the number of {project} is not known: {e}. Is the repository private?"))
        .fix(format!("--number <number>. How to find it: {how}")))
}

/// The token that the forge gives to this job.
fn token(installation: &str, fingerprint: &str) -> Result<Word, Fault> {
    let var = |n: &str| std::env::var(n).ok().filter(|v| !v.is_empty());
    if let Some(t) = var("KERMANICH_ID_TOKEN") {
        return Ok(Word(t));
    }
    let none = |t: &str, fix: &str| Fault::new("NoToken", t).fix(fix);
    match (var("ACTIONS_ID_TOKEN_REQUEST_URL"), var("ACTIONS_ID_TOKEN_REQUEST_TOKEN")) {
        (Some(url), Some(t)) => {
            let who = escape(&audience(Forge::GitHub, installation, fingerprint));
            let and = if url.contains('?') { '&' } else { '?' };
            let j = fetch(&format!("{url}{and}audience={who}"), &format!("authorization: bearer {t}"))
                .map_err(|e| none(&format!("GitHub gave no token: {e}"), "run the job again"))?;
            let t = j["value"].as_str().ok_or_else(|| none("GitHub gave no token", "run the job again"))?;
            Ok(Word(t.into()))
        }
        _ if var("GITHUB_ACTIONS").is_some() => Err(none(
            "GitHub gives no token to this job. It never does for a pull request from a fork",
            "in the file of the job, under `permissions`: id-token: write",
        )),
        _ if var("GITLAB_CI").is_some() => Err(none(
            "GitLab has given no token to this job",
            &format!(
                "in the file of the job: id_tokens: {{KERMANICH_ID_TOKEN: {{aud: \"kermanich:{installation}\"}}}}"
            ),
        )),
        _ => Err(none("this is no job of GitHub Actions or GitLab CI", "kermanich signin, for a person")),
    }
}
async fn login(server: &str, rule: &str, json: bool) -> Out {
    // The key of a job must not take the place of the one that a person has here.
    if std::env::var_os("KERMANICH_REMOTE").is_none() {
        return Err(
            usage("the key of a job needs a folder of its own").fix("export KERMANICH_REMOTE=$(mktemp -d)")
        );
    }
    let to = JoinToken::read(server).filter(|t| !t.name.is_empty());
    let to = to.ok_or_else(|| usage("--server takes what `kermanich ci allow` has printed"))?;
    let key = remote::new_key()?;
    let token = token(&to.name, &key.fingerprint())?;
    remote::use_token(server)?;
    if !remote::open().await? {
        return Err(unexpected());
    }
    let mut left = 3;
    let r = loop {
        let q = signin::Request::Job { key, rule: rule.into(), token: token.clone() };
        match ask(Request::SignIn(q), 30.0).await {
            // The same key with the same token is the same request, so asking again does no harm.
            Err(f) if left > 0 && ["Unreachable", "Timeout", "NotLeader"].contains(&f.code.as_str()) => {
                left -= 1;
                tokio::time::sleep(std::time::Duration::from_secs(2)).await;
            }
            r => break r?,
        }
    };
    let Reply::SignIn(signin::Reply::Job { namespaces, until }) = r else { return Err(unexpected()) };
    Ok(match json {
        true => (format!("{:#}\n", serde_json::json!({"namespaces": namespaces, "until": until})), 0),
        false => (
            format!(
                "This job may work in {} until {}.\n",
                clean(&namespaces.join(", ")),
                crate::show::time(until)
            ),
            0,
        ),
    })
}
