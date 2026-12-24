//! Answers for the web console. Everything here only reads, and nothing is calculated that the
//! controllers do not use themselves: a page with its own idea of a rollout would be wrong one day.
use crate::{
    api::Api,
    builtin::service,
    db::{OpKind, OpRow, RunState, View},
    network,
    promote::Recipe,
    pulls::PullRow,
    rollout::{self, RolloutRow, Say},
};
use kermanich_model::{Id, Object, State};
use kermanich_proto::{
    Fault,
    look::{
        Because, CheckView, ClaimView, GroupView, InstallationView, NetworkView, OnMachine, PromotionView,
        PullView, Question, RejectedView, RolloutRules, RolloutRun, RolloutView, Told, VersionView, Versions,
        Way,
    },
    network::End,
};
use std::collections::{BTreeMap, BTreeSet};

/// Rollouts in one answer without a name. A page cannot show more.
const MANY: usize = 200;
/// How long a version that went back is news.
const NEWS_MS: u64 = 7 * 86_400_000;

impl Api {
    pub async fn look(&self, v: &View, q: Question) -> Result<Told, Fault> {
        Ok(match q {
            Question::Rollouts { of: Some((namespace, label)) } => {
                let o = self.find(v, &namespace, &label)?;
                if o.kind != "Service" {
                    return Err(Fault::new(
                        "NotPossible",
                        format!("a {} has no rollout of this kind", o.kind),
                    ));
                }
                Told::Rollouts(vec![self.rollout_view(v, &o)])
            }
            Question::Rollouts { of: None } => {
                let now = self.db().world.now();
                let open = |r: &RolloutRow| {
                    let fresh = |x: &rollout::Rejected| x.at + NEWS_MS > now;
                    r.run.is_some() || r.untested.is_some() || r.rejected.last().is_some_and(fresh)
                };
                let rows = v.rows::<RolloutRow>("").into_iter().filter(open);
                let objects = rows.filter_map(|r| v.object(&Id::parse(&r.object)?));
                let wanted = objects.filter(|o| o.state == State::Wanted && o.kind == "Service");
                Told::Rollouts(wanted.take(MANY).map(|o| self.rollout_view(v, &o)).collect())
            }
            Question::Network { namespace, label } => {
                let o = self.find(v, &namespace, &label)?;
                Told::Network(ways(v, &o, self.db().world.now()))
            }
            Question::Machine { name } => Told::Machine(on_machine(v, &name)),
            // `people::check` has refused already whoever may not.
            Question::MayDeploy { .. } => Told::Allowed,
            Question::Pulls => {
                let one = |r: PullRow| PullView {
                    repository: r.repository,
                    number: r.number,
                    head: r.head,
                    branch: r.branch,
                    planned_at: r.planned_at,
                    targets: r.targets,
                    merged: r.merged,
                    merged_at: r.merged_at,
                };
                Told::Pulls(v.rows::<PullRow>("").into_iter().map(one).collect())
            }
            Question::Versions => Told::Versions(self.versions(v).await),
        })
    }

    fn rollout_view(&self, v: &View, o: &Object) -> RolloutView {
        let now = self.db().world.now();
        let seen = service::look(&self.c, v, o, now);
        let (f, r) = (&seen.facts, &seen.row);
        let (says, fix) = match rollout::advance(r, f, &o.id).1 {
            Say::Calm => (String::new(), String::new()),
            Say::Wait(t) => (t, String::new()),
            Say::Job(job, _) => (format!("{job} starts"), String::new()),
            Say::Trouble(t, fix) => (t, fix),
        };
        let jobs = |l: &[(String, Option<RunState>)]| {
            l.iter().map(|(j, s)| (j.clone(), s.map(|s| format!("{s:?}")))).collect()
        };
        let mut names: Vec<String> = r.run.iter().map(|x| x.to.version.clone()).collect();
        for n in r.split.iter().map(|p| &p.version).chain(f.copies.keys()) {
            if !names.contains(n) {
                names.push(n.clone());
            }
        }
        let reporters = self.c.nodes.each(|_, _| ()).len() as u32;
        let version = |n: String| {
            let c = f.copies.get(&n).cloned().unwrap_or_default();
            let checks = f.reports.get(&n).into_iter().flatten().map(|x| CheckView {
                measure: x.measure,
                limit: x.limit,
                reporters,
                judgement: x.answer.judge(x.limit),
                answer: x.answer.clone(),
                early: x.early.clone(),
                quiet: x.quiet,
            });
            VersionView {
                weight: r.split.iter().find(|p| p.version == n).and_then(|p| p.weight),
                live: c.live as u32,
                ready: c.ready as u32,
                trouble: c.trouble,
                checks: checks.collect(),
                version: n,
            }
        };
        RolloutView {
            namespace: v.path(&o.namespace),
            object: o.label(),
            now,
            run: r.run.as_ref().map(|x| RolloutRun {
                id: x.id.clone(),
                to: x.to.version.clone(),
                from: x.from.as_ref().map(|k| k.version.clone()),
                stage: format!("{:?}", x.stage),
                step: x.step as u32,
                since: x.since,
                started: x.started,
                stuck: x.stuck.clone(),
            }),
            rules: RolloutRules {
                steps: f.rules.steps.clone(),
                first_ms: f.rules.first_ms,
                hold_ms: f.rules.hold_ms,
                watch_ms: f.rules.watch_ms,
                deadline_ms: f.rules.deadline_ms,
                goes_back: f.rules.go_back,
                one_only: f.rules.one_only,
                before: jobs(&f.before),
                after: jobs(&f.after),
            },
            says,
            fix,
            wanted_copies: f.want as u32,
            versions: names.into_iter().map(version).collect(),
            stable: r.stable.as_ref().map(|k| k.version.clone()),
            previous: r.previous.as_ref().filter(|_| f.previous_there).map(|k| k.version.clone()),
            rejected: r
                .rejected
                .iter()
                .map(|x| RejectedView { version: x.version.clone(), why: x.why.clone(), at: x.at })
                .collect(),
            untested: r.untested.clone(),
            last: r.last.clone(),
            claims: claims(v, o, now),
        }
    }

    async fn versions(&self, v: &View) -> Versions {
        let mut out = Versions { installation: self.c.installation.clone(), ..Versions::default() };
        let Some(p) = &self.promoter else { return out };
        let one = |(name, told, targets)| InstallationView { name, told, targets };
        out.installations = p.told().into_iter().map(one).collect();
        let runs = p.runs();
        for o in v.of_kind("Promotion").into_iter().filter(|o| o.state != State::Retiring) {
            let what = format!("{} {}", v.path(&o.namespace), o.label());
            let last = runs.values().filter(|r| r.what == what).max_by_key(|r| r.started);
            let newest = last.and_then(|r| r.inputs.get("commit")?.as_text().map(str::to_owned));
            let mut view = PromotionView {
                namespace: v.path(&o.namespace),
                object: o.label(),
                package: String::new(),
                newest: newest.unwrap_or_default(),
                groups: vec![],
                trouble: String::new(),
                pins: BTreeMap::new(),
            };
            let recipe = match p.set_of(v, &o) {
                Some(targets) => p.recipe(v, &targets, &o).await,
                None => Err(Fault::new("NotFound", "its TargetSet does not exist")),
            };
            // What the last run was made of is better than nothing, and the page says why.
            let recipe = recipe.map_err(|f| view.trouble = f.text).ok();
            let recipe = recipe.or_else(|| last.and_then(|r| r.definition.parse::<Recipe>().ok()));
            if let Some(r) = recipe {
                let folders: Vec<String> = r.groups.iter().flat_map(|g| g.targets.keys().cloned()).collect();
                match p.pins.read(&r.repository, &r.package, &folders, None).await {
                    Ok(pins) => {
                        view.pins = pins.into_iter().filter_map(|(f, p)| Some((f, p.commit?))).collect();
                    }
                    Err(f) => view.trouble = f.text,
                }
                view.package = r.package;
                let group = |g: crate::promote::Group| GroupView {
                    name: g.name,
                    policy: g.policy,
                    targets: g.targets,
                };
                view.groups = r.groups.into_iter().map(group).collect();
            }
            out.promotions.push(view);
        }
        out
    }
}

fn claims(v: &View, o: &Object, now: u64) -> Vec<ClaimView> {
    let one = |r: OpRow| match r.kind {
        OpKind::Claim { kind, value, until } if until > now => {
            Some(ClaimView { id: r.id, kind, value, until, by: r.asked.by, reason: r.asked.reason })
        }
        _ => None,
    };
    v.operations(&o.id).into_iter().filter_map(one).collect()
}

/// `because` of a permission: `Service/shop in /shop: spec.uses.0`.
fn because(v: &View, text: &str) -> Because {
    let parts = text.split_once(" in ").and_then(|(o, rest)| Some((o, rest.split_once(": ")?)));
    let Some((label, (namespace, path))) = parts else {
        return Because { path: text.into(), ..Because::default() };
    };
    let mut o = v.namespace_at(namespace).and_then(|n| v.named(&n.id, label));
    // A part of an add-on is written nowhere. The add-on is.
    while let Some(x) = o.take_if(|x| x.origin.file.is_empty() && x.owner.is_some()) {
        o = x.owner.as_ref().and_then(|p| v.object(p));
    }
    let (file, line) = o.map(|o| (o.origin.file, o.origin.line)).unwrap_or_default();
    Because { namespace: namespace.into(), object: label.into(), path: path.into(), file, line }
}
/// Both sides of one object. An add-on such as `Postgres` is what it consists of.
fn ways(v: &View, o: &Object, now: u64) -> NetworkView {
    let mut mine: BTreeSet<Id> =
        network::targets(v, &o.namespace, &o.label()).into_iter().map(|t| t.0).collect();
    mine.insert(o.id.clone());
    let end = |e: &End| {
        let what = match e {
            End::Workload(id) if *id == network::cores() => {
                "the engine, from the machines with a core".into()
            }
            End::Workload(id) => {
                let o = v.object(id)?;
                return Some((Some((v.path(&o.namespace), o.label())), String::new()));
            }
            End::AnyWorkload => "every program of this installation".into(),
            End::Outside => "everything outside of this installation".into(),
            End::Addresses(a) => a.clone(),
            End::Nodes => "programs on the machines themselves".into(),
            End::Edge => "the proxies for requests from outside".into(),
        };
        Some((None, what))
    };
    let is_me = |e: &End| matches!(e, End::Workload(w) if mine.contains(w));
    let (mut callers, mut callees) = (BTreeSet::new(), BTreeSet::new());
    for a in network::allows(v, now) {
        let (from, to) = (is_me(&a.from), is_me(&a.to));
        // That copies of one program reach each other is no news.
        if from && to {
            continue;
        }
        let add = |list: &mut BTreeSet<Way>, e: &End| {
            if let Some((who, what)) = end(e) {
                list.insert(Way { who, what, port: a.port, udp: a.udp, because: because(v, &a.because) });
            }
        };
        if to || a.to == End::AnyWorkload {
            add(&mut callers, &a.from);
        }
        if from || a.from == End::AnyWorkload {
            add(&mut callees, &a.to);
        }
    }
    for w in network::ways_out(v).into_iter().filter(|w| mine.contains(&w.from)) {
        let because = because(v, &w.because);
        callees.insert(Way { who: None, what: w.host, port: Some(w.port), udp: false, because });
    }
    let policies = v.of_kind("NetworkPolicy").into_iter().filter(|p| p.state != State::Retiring);
    let (path, closed) = (v.path(&o.namespace), network::closed(v));
    NetworkView {
        enforced: closed.covers(&path),
        by_default: closed.covers(&path) && !closed.by_policy(&path),
        policies: policies.map(|p| (v.path(&p.namespace), p.label())).collect(),
        callers: callers.into_iter().collect(),
        callees: callees.into_iter().collect(),
    }
}

/// What is on one node, newest first. Copies that are gone are left out.
fn on_machine(v: &View, name: &str) -> Vec<OnMachine> {
    let Ok(m) = crate::nodes::named(v, name) else { return vec![] };
    let mut all = vec![];
    for o in v.objects() {
        for c in v.copies(&o.id).into_iter().filter(|c| c.node == m.node && !c.lost) {
            let state = match &c.stop {
                Some(why) => format!("stops: {why}"),
                None => c.phase.map_or("starts".into(), |p| format!("{p:?}").to_lowercase()),
            };
            let volume = |id: &Id| v.object(id).map_or_else(|| id.to_string(), |o| o.label());
            all.push(OnMachine {
                namespace: v.path(&o.namespace),
                object: o.label(),
                copy: c.id.to_string(),
                state,
                ready: c.ready,
                created: c.created,
                volumes: c.volumes.iter().map(volume).collect(),
            });
        }
    }
    all.sort_by_key(|c| std::cmp::Reverse(c.created));
    all
}
