//! Jobs of a CI system: each attack from `spec12-release.md`, section 8, and that the honest way works.
use super::{Core, cluster::World4, paused};
use crate::{ci::JobRow, people, world::sleep_ms};
use kermanich_github::provider::{Key, Provider as There};
use kermanich_proto::{
    Fault,
    ci::{Forge, GITHUB, Rule, audience},
    client::{Reply as Said, Request},
    cluster::{ClusterReply, ClusterRequest, Role},
    signin::{Reply, Request as Ask, Word},
    tls::{PublicKey, SecretKey},
};
use serde_json::{Value as Json, json};
use std::sync::Arc;
use tokio::sync::mpsc;

const LAB: &str = "https://gitlab.example.com";
const MINUTE: u64 = 60_000;

fn rule() -> Rule {
    Rule {
        name: "plans".into(),
        forge: Forge::GitHub,
        issuer: GITHUB.into(),
        project: "acme/shop".into(),
        number: 4711,
        event: Some("pull_request".into()),
        branch: Some("main".into()),
        environment: None,
        protected: false,
        namespaces: vec!["/shop".into()],
        role: Role::Planner,
    }
}
async fn ask(c: &Core, who: &str, q: Request) -> Result<Said, Fault> {
    let (tx, _rx) = mpsc::channel(16);
    c.api.answer(who, q, &tx).await
}
async fn allow(c: &Core, r: Rule) -> Result<Said, Fault> {
    ask(c, "root", Request::Cluster(ClusterRequest::CiAllow(Box::new(r)))).await
}
/// The installation, with a forge that signs what the test says.
struct World {
    w: World4,
    forge: Arc<There>,
}
impl World {
    async fn new(issuer: &str) -> World {
        let w = World4::new(1, 1).await;
        let forge = Arc::new(There::new(issuer, "", "", ""));
        *w.m.provider.there.lock().unwrap() = Some(forge.clone());
        *w.m.provider.world.lock().unwrap() = Some(w.core().db.world.clone());
        World { w, forge }
    }
    fn core(&self) -> &Core {
        self.w.core()
    }
    /// What GitHub says about a job of a pull request, with these changes. `null` takes a claim away.
    fn claims(&self, key: &PublicKey, change: Json) -> Json {
        let c = self.core();
        let now = c.db.world.now() / 1000;
        let gitlab = self.forge.issuer == LAB;
        let forge = if gitlab { Forge::GitLab } else { Forge::GitHub };
        let base = json!({"iss": self.forge.issuer, "aud": audience(forge, &c.api.c.installation, &key.fingerprint()),
            "iat": now, "nbf": now, "exp": now + 300, "jti": SecretKey::fresh().public().hex(), "sub": "whatever:it:is"});
        let mut all = base.as_object().unwrap().clone();
        let more = match gitlab {
            true => {
                json!({"project_id": "4711", "pipeline_source": "push", "ref": "main", "ref_type": "branch",
                "ref_protected": "true", "user_login": "ann", "job_id": "9"})
            }
            false => json!({"repository_id": "4711", "repository": "acme/shop", "event_name": "pull_request",
                "ref": "refs/pull/7/merge", "base_ref": "main", "head_ref": "new", "actor": "ann", "run_id": "9"}),
        };
        for (k, v) in more.as_object().unwrap().iter().chain(change.as_object().unwrap()) {
            all.insert(k.clone(), v.clone());
        }
        all.retain(|_, v| !v.is_null());
        Json::Object(all)
    }
    fn token(&self, claims: &Json) -> Word {
        let s = self.forge.s.lock().unwrap();
        Word(s.key.sign(&s.kid, claims))
    }
    async fn come(&self, key: &PublicKey, rule: &str, token: Word) -> Result<u64, String> {
        let q = Ask::Job { key: *key, rule: rule.into(), token };
        match ask(self.core(), crate::signin::COMPUTER, Request::SignIn(q)).await {
            Ok(Said::SignIn(Reply::Job { until, .. })) => Ok(until),
            Ok(x) => panic!("{x:?}"),
            Err(f) => Err(f.text),
        }
    }
    /// A job with these claims and a key of its own.
    async fn job(&self, change: Json) -> Result<PublicKey, String> {
        let key = SecretKey::fresh().public();
        let t = self.token(&self.claims(&key, change));
        self.come(&key, "plans", t).await.map(|_| key)
    }
    fn who(&self, key: &PublicKey) -> Option<String> {
        people::by_key(&self.core().db.view(), key, self.core().db.world.now())
    }
}
fn files(namespace: &str) -> kermanich_proto::client::Files {
    let target = format!("target: 01k9x3m7q2v8r4t6w0y1z5abce\ninstallation: e2e\nnamespace: {namespace}\n");
    let a = "---\nkind: Secret\nname: a\nspec: {source: {import: {keys: [k]}}}\n";
    vec![("t/target.yaml".into(), target.into()), ("t/a.yaml".into(), a.into())].into_iter().collect()
}

#[test]
fn a_job_plans_and_does_nothing_else() {
    paused(async {
        let w = World::new(GITHUB).await;
        let c = w.core();
        allow(c, rule()).await.unwrap();
        let key = w.job(json!({})).await.unwrap();
        let who = w.who(&key).unwrap();
        assert_eq!(who, "plans (ci)");
        let plan = |n: &str| Request::Plan { files: files(n), target: "t".into() };
        assert!(matches!(ask(c, &who, plan("/shop")).await, Ok(Said::Plan(_))));
        assert!(people::sends_files(&c.db.view(), &who));
        let code = async |q| ask(c, &who, q).await.unwrap_err().code;
        assert_eq!(code(plan("/bank")).await, "NotAllowed");
        assert_eq!(code(plan("/shopping")).await, "NotAllowed");
        // There are no roles yet, which lets a login do everything. Not a job.
        for q in [
            Request::Apply { files: files("/shop"), target: "t".into(), expect: None },
            Request::Status,
            Request::Approvers,
            Request::Sync { target: None },
            Request::Get { namespace: "/shop".into(), label: "Secret/a".into() },
            Request::SetSecret { namespace: "/shop".into(), name: "a".into(), keys: vec![] },
            Request::Cluster(ClusterRequest::CiRules),
            Request::Cluster(ClusterRequest::CiAllow(Box::new(rule()))),
            Request::Cluster(ClusterRequest::Grant {
                person: "x".into(),
                namespace: "/".into(),
                role: Role::Owner,
            }),
            Request::SignIn(Ask::Offer),
        ] {
            assert_eq!(code(q.clone()).await, "NotAllowed", "{q:?}");
        }
        match ask(c, &who, Request::List { kind: None, namespace: None }).await.unwrap() {
            Said::Objects { objects, .. } => assert!(objects.is_empty()),
            x => panic!("{x:?}"),
        }
        // Not longer than it takes, and out at once when the rule goes.
        let other = w.job(json!({})).await.unwrap();
        sleep_ms(15 * MINUTE).await;
        assert_eq!(w.who(&key), None);
        let new = w.job(json!({})).await.unwrap();
        assert!(w.who(&new).is_some() && w.who(&other).is_none());
        ask(c, "root", Request::Cluster(ClusterRequest::CiForget { name: "plans".into() })).await.unwrap();
        assert_eq!(w.who(&new), None);
        assert!(w.job(json!({})).await.unwrap_err().contains("no rule `plans`"));
    });
}
#[test]
fn strangers_and_other_jobs_stay_out() {
    paused(async {
        let w = World::new(GITHUB).await;
        allow(w.core(), rule()).await.unwrap();
        w.job(json!({})).await.unwrap();
        for (change, why) in [
            // Another repository, also one that has taken the old name.
            (json!({"repository_id": "4712"}), "no rule `plans`"),
            (json!({"repository_id": null}), "no rule `plans`"),
            // Files of a stranger, run with the rights of the repository.
            (json!({"event_name": "pull_request_target", "ref": "refs/heads/main"}), "never let in"),
            (json!({"event_name": "workflow_run", "ref": "refs/heads/main"}), "never let in"),
            (json!({"event_name": "issue_comment", "ref": "refs/heads/main"}), "never let in"),
            (json!({"event_name": "push", "ref": "refs/heads/main"}), "wants the event"),
            (json!({"base_ref": "main2"}), "wants the branch"),
            (json!({"base_ref": "refs/heads/main"}), "wants the branch"),
            // Made for others, too old, too early, from elsewhere.
            (json!({"aud": "sts.amazonaws.com"}), "another client"),
            (json!({"iss": "https://evil.example.com"}), "another issuer"),
            (json!({"exp": 1}), "too old"),
            (json!({"iat": 1}), "long ago"),
            (json!({"nbf": 99_999_999_999u64}), "from the future"),
            (json!({"jti": null}), "no number"),
        ] {
            let e = w.job(change.clone()).await.unwrap_err();
            assert!(e.contains(why), "{change}: {e}");
        }
        // The token of one job in the hands of another.
        let (key, thief) = (SecretKey::fresh().public(), SecretKey::fresh().public());
        let claims = w.claims(&key, json!({}));
        assert!(w.come(&thief, "plans", w.token(&claims)).await.unwrap_err().contains("another client"));
        // Signed by somebody else, who calls the key as the forge does.
        let evil = Key::curve();
        let t = Word(evil.sign(&w.forge.s.lock().unwrap().kid, &claims));
        assert!(w.come(&key, "plans", t).await.unwrap_err().contains("not signed by the forge"));
        let none = claims.clone();
        let t = Word(evil.sign_as(&json!({"alg": "none"}), &none));
        assert!(w.come(&key, "plans", t).await.is_err());
        // Nobody can ask which rules there are.
        let at_all = w.come(&key, "other", w.token(&claims)).await.unwrap_err();
        assert!(at_all.contains("no rule `other` is for it"), "{at_all}");
        let rows = w.core().db.view().rows::<JobRow>("").len();
        assert_eq!(rows, 1, "only the honest job got in");
        // The forge has new keys.
        {
            let mut s = w.forge.s.lock().unwrap();
            (s.kid, s.key) = ("two".into(), Key::curve());
        }
        sleep_ms(MINUTE).await;
        w.job(json!({})).await.unwrap();
        // A job that holds something for hours is not forgotten when others come.
        let long = w.job(json!({})).await.unwrap();
        let v = w.core().db.view();
        let j = v.row::<JobRow>(&long.fingerprint()).unwrap();
        let mut tx = w.core().db.tx("test");
        tx.put(JobRow { until: j.until + 180 * MINUTE, ..j });
        w.core().db.commit(tx).await.unwrap();
        sleep_ms(70 * MINUTE).await;
        w.job(json!({})).await.unwrap();
        assert!(w.who(&long).is_some());
        // It is away: who is known plans on, and the known keys go on for an hour.
        w.forge.s.lock().unwrap().down = true;
        w.job(json!({})).await.unwrap();
        sleep_ms(61 * MINUTE).await;
        assert!(w.job(json!({})).await.unwrap_err().contains("503"));
    });
}
#[test]
fn a_token_is_good_for_one_job() {
    paused(async {
        let w = World::new(LAB).await;
        let c = w.core();
        let gitlab =
            Rule { forge: Forge::GitLab, issuer: LAB.into(), event: None, protected: true, ..rule() };
        allow(c, gitlab.clone()).await.unwrap();
        // GitLab does not put the key into it, so only the first one gets in.
        let (key, thief) = (SecretKey::fresh().public(), SecretKey::fresh().public());
        let t = w.token(&w.claims(&key, json!({})));
        let until = w.come(&key, "plans", t.clone()).await.unwrap();
        assert!(w.come(&thief, "plans", t.clone()).await.unwrap_err().contains("used already"));
        // An answer that was lost.
        sleep_ms(1_000).await;
        assert_eq!(w.come(&key, "plans", t.clone()).await, Ok(until));
        // Changing the rule sends everybody out, and does not make the token good again.
        allow(c, Rule { namespaces: vec!["/bank".into()], ..gitlab.clone() }).await.unwrap();
        assert_eq!(w.who(&key), None);
        assert!(w.come(&thief, "plans", t.clone()).await.unwrap_err().contains("used already"));
        assert!(w.come(&key, "plans", t).await.unwrap_err().contains("used already"));
        for (change, why) in [
            (json!({"ref": "main", "ref_type": "tag"}), "wants the branch"),
            (json!({"ref_protected": "false"}), "protected branch"),
            (json!({"ref": "main-2"}), "wants the branch"),
            (json!({"project_id": "1"}), "no rule `plans`"),
            // The pipeline of a fork, which a member has started in the project.
            (json!({"pipeline_source": "merge_request_event", "source_project_id": "99"}), "another project"),
        ] {
            let e = w.job(change.clone()).await.unwrap_err();
            assert!(e.contains(why), "{change}: {e}");
        }
        w.job(json!({"pipeline_source": "merge_request_event", "source_project_id": "4711"})).await.unwrap();
        // The key of a person does not become one of a job.
        let person = SecretKey::fresh().public();
        c.links.nodes.set_cores(vec![kermanich_proto::join::CoreAt {
            address: "192.0.2.1:14610".parse().unwrap(),
            key: SecretKey::fresh().public(),
        }]);
        let q = ClusterRequest::AddKey { person: "ann".into(), key: person };
        ask(c, "root", Request::Cluster(q)).await.unwrap();
        let t = w.token(&w.claims(&person, json!({})));
        assert!(w.come(&person, "plans", t).await.unwrap_err().contains("belongs to a person"));
        // Many at once, but not without an end.
        let open = |w: &World| {
            let now = w.core().db.world.now();
            w.core().db.view().rows::<JobRow>("").iter().filter(|j| j.until > now).count()
        };
        while open(&w) < 50 {
            w.job(json!({})).await.unwrap();
        }
        w.job(json!({})).await.unwrap_err();
        sleep_ms(15 * MINUTE).await;
        w.job(json!({})).await.unwrap();
    });
}
/// An owner changes the rule while a job is on its way in.
#[test]
fn a_rule_that_changes_meanwhile_counts() {
    paused(async {
        let w = World::new(GITHUB).await;
        let c = w.core();
        allow(c, rule()).await.unwrap();
        let turn = c.api.signin.turn.lock().await;
        let change = async {
            // The token is checked by now, and the job waits for its turn.
            sleep_ms(10).await;
            let mut row = c.db.view().row::<crate::ci::RuleRow>("plans").unwrap();
            row.is.namespaces = vec!["/bank".into()];
            let mut tx = c.db.tx("root");
            tx.put(row);
            c.db.commit(tx).await.unwrap();
            drop(turn);
        };
        let (came, ()) = tokio::join!(w.job(json!({})), change);
        assert!(came.unwrap_err().contains("just changed"));
        assert!(c.db.view().rows::<JobRow>("").is_empty());
    });
}
#[test]
fn rules_that_let_in_too_much_are_refused() {
    paused(async {
        let w = World::new(GITHUB).await;
        let c = w.core();
        let r = rule;
        let some = |t: &str| Some(t.to_owned());
        for (bad, why) in [
            (Rule { event: None, branch: None, protected: true, ..r() }, "every job"),
            (Rule { role: Role::Developer, ..r() }, "a planner or a tester"),
            (Rule { event: some("pull_request_target"), ..r() }, "never let in"),
            (Rule { branch: some("release/*"), ..r() }, "There is no `*`"),
            (Rule { environment: some(""), ..r() }, "as a whole"),
            (Rule { issuer: "https://evil.example.com".into(), ..r() }, "tokens of GitHub"),
            (Rule { forge: Forge::GitLab, issuer: "http://gitlab.example.com".into(), ..r() }, "https://"),
            (Rule { number: 0, ..r() }, "number"),
            (Rule { namespaces: vec![], ..r() }, "namespace"),
            (Rule { namespaces: vec!["shop".into()], ..r() }, "namespace"),
            (Rule { name: "a (ui)".into(), ..r() }, "login"),
        ] {
            let e = allow(c, bad.clone()).await.unwrap_err();
            assert!(e.text.contains(why), "{bad:?}: {}", e.text);
        }
        assert_eq!(w.w.core().db.view().rows::<crate::ci::RuleRow>("").len(), 0);
        allow(c, Rule { environment: some("production"), ..r() }).await.unwrap();
        assert!(w.job(json!({})).await.unwrap_err().contains("this job has `nothing`"));
        w.job(json!({"environment": "production"})).await.unwrap();
        match ask(c, "root", Request::Cluster(ClusterRequest::CiRules)).await.unwrap() {
            Said::Cluster(ClusterReply::CiRules { rules, .. }) => {
                assert_eq!(rules.len(), 1);
                assert_eq!(rules[0].last_job, "pull_request refs/pull/7/merge by ann, run 9");
            }
            x => panic!("{x:?}"),
        }
        // Only an owner says who may come.
        let grant = |person: &str, role| {
            Request::Cluster(ClusterRequest::Grant { person: person.into(), namespace: "/".into(), role })
        };
        for (p, role) in [("own", Role::Owner), ("ops", Role::Operator), ("bot", Role::Planner)] {
            ask(c, "root", grant(p, role)).await.unwrap();
        }
        let q = |r| Request::Cluster(ClusterRequest::CiAllow(Box::new(r)));
        assert_eq!(ask(c, "ops", q(r())).await.unwrap_err().code, "NotAllowed");
        ask(c, "own", q(r())).await.unwrap();
        // A key that may only plan is the same without a forge.
        let plan = || Request::Plan { files: files("/shop"), target: "t".into() };
        ask(c, "bot (key)", plan()).await.unwrap();
        assert_eq!(ask(c, "bot (key)", Request::Status).await.unwrap_err().code, "NotAllowed");
        let apply = Request::Apply { files: files("/shop"), target: "t".into(), expect: None };
        assert_eq!(ask(c, "bot (key)", apply).await.unwrap_err().code, "NotAllowed");
        ask(c, "root", grant("eye", Role::Viewer)).await.unwrap();
        assert_eq!(ask(c, "eye", plan()).await.unwrap_err().code, "NotAllowed");
    });
}
