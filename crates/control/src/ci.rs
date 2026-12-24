//! Jobs of a CI system: which may plan or test, and how one proves that it is such a job.
//!
//! Prior art: how AWS and Vault take these tokens, and what went wrong there. Their rules compare the `sub` claim,
//! often with a `*` in it, so that a branch or a repository with a chosen name fits. GitHub changed what is in `sub`
//! in 2026. Here every claim is compared by itself and as a whole, the repository by its number, and a rule that names
//! neither event, branch nor environment is refused. See `spec12-release.md`, section 8, for the attacks.
use crate::{
    db::{Row, Tx, View},
    people::{self, GrantRow},
    signin::{APART, OLD, SignIn, Told, crowded},
};
use kermanich_github::oidc::{self, Claims, Expected, Keys, No};
use kermanich_model::Value;
use kermanich_proto::{
    Fault,
    ci::{Forge, GITHUB, Rule, RuleView, audience},
    client,
    cluster::{ClusterReply, ClusterRequest, Role},
    signin::{Reply, Word},
    tls::PublicKey,
};
use serde::{Deserialize, Serialize};

/// Behind the name of a rule, as the name of whoever came in through it.
pub const BY_JOB: &str = " (ci)";
const MINUTE: u64 = 60_000;
/// Long enough to plan, and too short for whoever finds the key afterwards.
const LASTS: u64 = 15 * MINUTE;
/// A token of which nobody takes a second one. Longer than any forge lets it live after it was made for us:
/// `oidc::check` refuses those that were made more than ten minutes ago.
const REMEMBERED: u64 = 60 * MINUTE;
/// No job runs for longer, whatever it holds.
const LONGEST: u64 = 24 * 60 * MINUTE;
/// So much of the hash of its key stands in the name of a job that tests: 128 bits. The name decides whose environment is
/// whose, so nobody may ever get that of another, not by chance and not by trying keys.
const NUMBER: usize = 32;
/// Jobs of one rule at once.
const JOBS: usize = 50;
/// Events of GitHub in which the files that run come from a branch that somebody of the repository has pushed.
/// `pull_request_target`, `workflow_run`, `issue_comment` and the like run with rights, often on files of a stranger.
const EVENTS: [&str; 7] =
    ["pull_request", "push", "merge_group", "workflow_dispatch", "schedule", "release", "deployment"];

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RuleRow {
    #[serde(skip)]
    pub rev: u64,
    pub name: String,
    pub is: Rule,
    pub by: String,
    pub since: u64,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct JobRow {
    #[serde(skip)]
    pub rev: u64,
    /// Fingerprint of the key that the job has made for itself.
    pub key: String,
    pub rule: String,
    /// The number of the token, so that it is good for one job.
    pub token: String,
    /// In words, for people.
    pub what: String,
    pub since: u64,
    pub until: u64,
}
impl Row for RuleRow {
    const TABLE: &'static str = "ci_rules";
    fn key(&self) -> String {
        self.name.clone()
    }
    fn rev(&mut self) -> &mut u64 {
        &mut self.rev
    }
}
impl Row for JobRow {
    const TABLE: &'static str = "ci_jobs";
    fn key(&self) -> String {
        self.key.clone()
    }
    fn rev(&mut self) -> &mut u64 {
        &mut self.rev
    }
}

/// The name of a job that has proven this key and may still do something.
pub fn by_key(v: &View, key: &PublicKey, now: u64) -> Option<String> {
    let j = v.row::<JobRow>(&key.fingerprint()).filter(|j| j.until > now)?;
    v.row::<RuleRow>(&j.rule).map(|r| name(&r, &j))
}
/// Jobs that test hold environments, so each of them has a name of its own: `shop`, 32 letters of its key, ` (ci)`.
fn name(r: &RuleRow, j: &JobRow) -> String {
    match r.is.role {
        Role::Tester => {
            // Every fingerprint begins with the same letters.
            let hash = j.key.strip_prefix("SHA256:").unwrap_or(&j.key);
            format!("{} {}{BY_JOB}", r.name, hash.get(..NUMBER).unwrap_or(hash))
        }
        _ => format!("{}{BY_JOB}", r.name),
    }
}
/// The rule through which a job came, and for everybody else the name itself. All jobs of a rule count as one person.
pub fn side(who: &str) -> &str {
    who.strip_suffix(BY_JOB).map_or(who, |w| w.split_once(' ').map_or(w, |x| x.0))
}
/// A job that tests stays as long as it has an environment, and long enough afterwards to take the next one.
pub fn stays(v: &View, tx: &mut Tx, who: &str, until: Option<u64>) {
    let Some(r) = who.strip_suffix(BY_JOB).and_then(|_| v.row::<RuleRow>(side(who))) else { return };
    let its = v.rows::<JobRow>("").into_iter().filter(|j| j.rule == r.name && j.until > tx.now);
    if let Some(mut j) = its.into_iter().find(|j| name(&r, j) == who) {
        let next = until.unwrap_or(0).max(tx.now + LASTS).min(j.since + LONGEST);
        // Each question of whoever waits comes here. One write in a minute is enough.
        if j.until.abs_diff(next) >= MINUTE {
            j.until = next;
            tx.put(j);
        }
    }
}
pub fn rights(v: &View, who: &str) -> Vec<GrantRow> {
    let rule = side(who);
    let Some(r) = v.row::<RuleRow>(rule) else { return vec![] };
    let grant = |n: &String| GrantRow {
        rev: 0,
        person: rule.into(),
        namespace: n.clone(),
        role: r.is.role,
        by: r.by.clone(),
        since: r.since,
    };
    r.is.namespaces.iter().map(grant).collect()
}

fn bad(why: impl Into<String>) -> Fault {
    Fault::new("BadRule", why)
}
fn good(r: &Rule) -> Told<()> {
    people::plain(&r.name)?;
    let odd =
        |t: &str| t.is_empty() || t.len() > 300 || t.chars().any(|c| c.is_control() || c.is_whitespace());
    let https = r.issuer.strip_prefix("https://").is_some_and(|h| !odd(h) && !h.contains(['?', '#', '@']));
    if !https || r.issuer.ends_with('/') {
        return Err(bad("the address of the forge begins with https:// and has no / at its end"));
    }
    if r.forge == Forge::GitHub && r.issuer != GITHUB {
        return Err(bad(format!("tokens of GitHub come from {GITHUB}")));
    }
    if r.number == 0 || odd(&r.project) {
        return Err(bad("the repository is missing, or its number"));
    }
    if [&r.event, &r.branch, &r.environment].into_iter().flatten().any(|t| odd(t) || t.contains('*')) {
        return Err(bad("event, branch and environment are compared as a whole. There is no `*`"));
    }
    if r.event.is_none() && r.branch.is_none() && r.environment.is_none() {
        return Err(bad("this rule would let in every job of the repository, whatever it runs")
            .fix("--event pull_request, --branch main or --environment production"));
    }
    if let Some(e) = r.event.as_deref().filter(|e| r.forge == Forge::GitHub && !EVENTS.contains(e)) {
        return Err(bad(format!("jobs of `{e}` are never let in: they may run files of a stranger"))
            .fix(format!("one of {}", EVENTS.join(", "))));
    }
    let path =
        |n: &String| n == "/" || n.strip_prefix('/').is_some_and(|n| n.split('/').all(|p| !p.is_empty()));
    if !matches!(r.role, Role::Planner | Role::Tester) {
        return Err(bad("a job is a planner or a tester, and nothing else"));
    }
    if r.namespaces.is_empty() || !r.namespaces.iter().all(path) {
        return Err(bad("write a namespace such as /shop"));
    }
    Ok(())
}

/// Why this job does not fit the rule. The token is checked already.
fn unfit(r: &Rule, c: &Claims) -> Option<String> {
    let says = |claim: &str| {
        c.text(claim).unwrap_or("nothing").chars().filter(|c| !c.is_control()).take(100).collect::<String>()
    };
    let (project, event) = match r.forge {
        Forge::GitHub => ("repository_id", "event_name"),
        Forge::GitLab => ("project_id", "pipeline_source"),
    };
    // Whoever does not come from the repository hears nothing about the rule.
    if c.number(project) != Some(r.number) {
        return Some("it is for another repository".into());
    }
    let is = c.text(event).unwrap_or_default();
    if r.forge == Forge::GitHub && !EVENTS.contains(&is) {
        return Some(format!("a job of `{}` is never let in", says(event)));
    }
    // GitLab can run the pipeline of a fork in the project itself, when a member asks for it.
    if r.forge == Forge::GitLab
        && c.text("source_project_id").is_some()
        && c.number("source_project_id") != Some(r.number)
    {
        return Some("the files of this merge request come from another project".into());
    }
    if let Some(e) = r.event.as_deref().filter(|e| *e != is) {
        return Some(format!("it wants the event `{e}`, and this job runs for `{}`", says(event)));
    }
    if let Some(b) = &r.branch {
        let (claim, want) = match (r.forge, is) {
            (Forge::GitHub, "pull_request") => ("base_ref", b.clone()),
            (Forge::GitHub, _) => ("ref", format!("refs/heads/{b}")),
            (Forge::GitLab, _) => ("ref", b.clone()),
        };
        // At GitLab a tag has the same kind of name as a branch.
        let branch = r.forge == Forge::GitHub || c.text("ref_type") == Some("branch");
        if c.text(claim) != Some(&want) || !branch {
            return Some(format!("it wants the branch `{b}`, and this job runs for `{}`", says(claim)));
        }
    }
    if let Some(e) = r.environment.as_deref().filter(|e| c.text("environment") != Some(e)) {
        return Some(format!("it wants the environment `{e}`, and this job has `{}`", says("environment")));
    }
    if r.protected && c.text("ref_protected") != Some("true") {
        return Some("it wants a protected branch".into());
    }
    None
}
/// For the log and for `kermanich ci list`.
fn words(r: &Rule, c: &Claims) -> String {
    let t = |k: &str| c.text(k).unwrap_or("?").to_owned();
    let t = match r.forge {
        Forge::GitHub => format!("{} {} by {}, run {}", t("event_name"), t("ref"), t("actor"), t("run_id")),
        Forge::GitLab => {
            format!("{} {} by {}, job {}", t("pipeline_source"), t("ref"), t("user_login"), t("job_id"))
        }
    };
    t.chars().filter(|c| !c.is_control()).take(300).collect()
}

impl SignIn {
    /// `newer`: those that we have did not fit.
    async fn forge(&self, issuer: &str, newer: bool) -> Told<Keys> {
        let now = self.now();
        let kept = self.forges.lock().unwrap().get(issuer).cloned();
        if let Some((_, k)) = kept.filter(|(at, _)| at + if newer { APART } else { OLD } > now) {
            return Ok(k);
        }
        let away = |e: String| {
            Fault::new("Forge", format!("{issuer}: {e}"))
                .fix("does this core reach it? Then run the job again")
        };
        let read = async |url: &str| self.read(url).await.map_err(|f| away(f.text));
        let at = oidc::describe_keys(issuer, &read(&oidc::description_of(issuer)).await?).map_err(away)?;
        let k = oidc::keys(&read(&at).await?).map_err(away)?;
        self.forges.lock().unwrap().insert(issuer.into(), (now, k.clone()));
        Ok(k)
    }
    /// The token is looked at once and thrown away. What counts then is the key of the job, for a short time.
    pub(crate) async fn job(&self, key: &PublicKey, rule: &str, token: &Word) -> Told<Reply> {
        // The same words for a rule that is not there and one for others: nobody can ask what we have.
        let no = |why: String| {
            Fault::new("NotAllowed", format!("this job may not come in: {why}")).fix("kermanich ci list")
        };
        let stranger = || no(format!("no rule `{rule}` is for it"));
        let print = key.fingerprint();
        let r = self.c.db.view().row::<RuleRow>(rule).ok_or_else(stranger)?.is;
        let claims = {
            let Ok(_place) = self.busy.try_acquire() else { return Err(crowded()) };
            let client = audience(r.forge, &self.c.installation, &print);
            let check = |k: &Keys| {
                let now = self.now() / 1000;
                oidc::check(&token.0, k, &Expected { issuer: &r.issuer, client: &client, nonce: None, now })
            };
            let first = check(&self.forge(&r.issuer, false).await?);
            let c = match first {
                Err(No::Key) => check(&self.forge(&r.issuer, true).await?),
                x => x,
            };
            c.map_err(|e| match e {
                No::Key => no("its token is not signed by the forge".into()),
                No::Other(w) => no(w),
            })?
        };
        let number = claims.text("jti").filter(|j| !j.is_empty() && j.len() <= 300);
        let number = number.ok_or_else(|| no("its token has no number".into()))?;
        self.change("core", |v, tx| {
            let now = tx.now;
            // Again, because it may have changed meanwhile.
            let row = v.row::<RuleRow>(rule).ok_or_else(stranger)?;
            if row.is != r {
                return Err(no("its rule was just changed. Run the job again".into()));
            }
            if let Some(why) = unfit(&r, &claims) {
                let own = why != "it is for another repository";
                return Err(if own { no(format!("rule `{rule}`: {why}")) } else { stranger() });
            }
            let all = v.rows::<JobRow>("");
            if let Some(j) = all.iter().find(|j| j.token == number || j.key == print) {
                // The answer was lost, and the same job asks again.
                if j.token == number && j.key == print && j.rule == rule && j.until > now {
                    return Ok(Reply::Job { namespaces: r.namespaces.clone(), until: j.until });
                }
                return Err(no("its token was used already".into()));
            }
            if v.row::<people::KeyRow>(&print).is_some() {
                return Err(no("its key belongs to a person".into()));
            }
            if all.iter().filter(|j| j.rule == rule && j.until > now).count() >= JOBS {
                return Err(crowded());
            }
            let old = |j: &&JobRow| j.since + REMEMBERED < now && j.until <= now;
            all.iter().filter(old).take(100).for_each(|j| tx.drop_row(j.clone()));
            let what = words(&r, &claims);
            let d = [
                ("rule", rule.into()),
                ("project", r.project.as_str().into()),
                ("job", what.as_str().into()),
            ];
            tx.audit(None, "job of CI signed in", Value::map(d));
            let (since, until) = (now, now + LASTS);
            let (key, token) = (print.clone(), number.to_owned());
            tx.put(JobRow { rev: 0, key, rule: rule.into(), token, what, since, until });
            Ok(Reply::Job { namespaces: r.namespaces.clone(), until })
        })
        .await
    }

    /// What an owner does.
    pub(crate) async fn ci(&self, who: &str, q: &ClusterRequest) -> Option<Told<ClusterReply>> {
        let done = match q {
            ClusterRequest::CiRules => Ok(()),
            ClusterRequest::CiAllow(r) => match good(r) {
                Ok(()) => self.rule(who, q, |v, tx| allow(v, tx, who, r)).await,
                Err(f) => Err(f),
            },
            ClusterRequest::CiForget { name } => self.rule(who, q, |v, tx| forget(v, tx, name)).await,
            _ => return None,
        };
        Some(done.map(|()| {
            let v = self.c.db.view();
            let jobs = v.rows::<JobRow>("");
            let show = |r: RuleRow| {
                let last = jobs.iter().filter(|j| j.rule == r.name).max_by_key(|j| j.since);
                RuleView {
                    rule: r.is,
                    by: r.by,
                    since: r.since,
                    last: last.map_or(0, |j| j.since),
                    last_job: last.map_or_else(String::new, |j| j.what.clone()),
                }
            };
            let rules = v.rows::<RuleRow>("").into_iter().map(show).collect();
            ClusterReply::CiRules { rules, installation: self.c.installation.clone(), token: self.token() }
        }))
    }
    async fn rule(&self, who: &str, q: &ClusterRequest, f: impl Fn(&View, &mut Tx) -> Told<()>) -> Told<()> {
        self.change(who, |v, tx| {
            people::check(v, who, &client::Request::Cluster(q.clone()))?;
            f(v, tx)
        })
        .await
    }
}
fn allow(v: &View, tx: &mut Tx, who: &str, r: &Rule) -> Told<()> {
    if v.format() < 2 {
        return Err(Fault::new("UpgradeNotFinished", "older cores do not know rules for CI")
            .fix("kermanich upgrade finish"));
    }
    if r.role == Role::Tester {
        crate::words::ready(v, 3, "the role `tester`")?;
    }
    let old = v.row::<RuleRow>(&r.name);
    // Whoever came in did so under the old conditions.
    v.rows::<JobRow>("").into_iter().filter(|j| j.rule == r.name).for_each(|j| out(tx, j));
    let d = [
        ("rule", r.name.as_str().into()),
        ("project", format!("{} ({})", r.project, r.number).into()),
        ("namespaces", r.namespaces.join(" ").into()),
    ];
    tx.audit(
        None,
        if r.role == Role::Tester { "CI allowed to test" } else { "CI allowed to plan" },
        Value::map(d),
    );
    let rev = old.map_or(0, |o| o.rev);
    tx.put(RuleRow { rev, name: r.name.clone(), is: r.clone(), by: who.into(), since: tx.now });
    Ok(())
}
fn forget(v: &View, tx: &mut Tx, name: &str) -> Told<()> {
    let Some(r) = v.row::<RuleRow>(name) else {
        return Err(Fault::new("NotFound", format!("there is no rule {name}")).fix("kermanich ci list"));
    };
    v.rows::<JobRow>("").into_iter().filter(|j| j.rule == name).for_each(|j| out(tx, j));
    tx.audit(None, "rule for CI removed", Value::map([("rule", name.into())]));
    tx.drop_row(r);
    Ok(())
}
/// Its row stays, so that its token is not used again.
fn out(tx: &mut Tx, mut j: JobRow) {
    if j.until > tx.now {
        j.until = tx.now;
        tx.put(j);
    }
}
