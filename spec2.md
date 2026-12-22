# core, build 2: changes that stop themselves

Status: built 2026-12-20, see `CUT2.md` for what is missing. Section 6 has only met a simulated GitHub. Section 10 is what has to be run on machines, and `e2e/build2` does it. Where the code decides something else than this text, section 12 says so.

After build 1 a commit reaches reality. After build 2 a *bad* commit does not get far: rollouts go back by themselves, changes reach installations group by group, plans appear on pull requests, and losing data takes a signature.

## 1. Scope

**In:** operations, workflow runs, `Service` rollouts with a version split, `Promotion` over several installations, signed approval, GitHub pull requests, scaling by hand and by `cpu` and `inFlight`.
**Out:** GitLab, the web console, roles (4), more than 20 installations per group.

## 2. Operations and claims

As in `sdk/spec2.md`. `pause`, `freeze` and `hold` are claims with an end; 24 h by default and 7 days at most. Every claim that is active shows up in `status` and in each plan it affects.

The temporary `kermanich allow` from build 1 is removed. `kermanich approve <operation>` replaces it.

## 3. Workflow runs

- A run is a row with its definition copied in. Each finished step is one commit in the store, so a restart continues at the next step.
- The outside effect of a step uses the same intent procedure as an engine call. The key is run ID plus step ID.
- Runs wait on timers in the store. 10,000 waiting runs cost rows, not memory.
- After an outage of the core, deadlines are extended by its length, and at most a tenth of the runs continue per minute.

## 4. Service rollouts

Follows [`service.md`](https://github.com/kermanich/design/blob/main/base-resources/service.md) section 6. In short:

1. `before` jobs. 2. One copy, ready for a minute. 3. For each step: add copies, move traffic, hold, ask the health question. 4. 100%, watch period, then `stable`.

| Rule | Why |
|---|---|
| Only a fresh, complete `value` within its limit continues | "no data" passed 251 of 1,000 bad versions in the simulation |
| `stable` only after the watch period | 135 of 1,000 |
| A new version does not end the watch on the previous one | 6 of 1,000 |
| A rejected version is never tried again by itself | otherwise about 420 retries per service |
| Every step has a deadline | 23 of 1,000 hang |
| The number of copies is not part of the version | otherwise 46% more rollouts, for nothing |
| Going back keeps the current secrets | old ones may be revoked |

- The run writes only the split. The `Service` controller makes it true.
- If both versions get worse together, the run pauses instead of going back.
- A rejection is written to the store and, with GitHub connected, opens a revert pull request with the evidence. It is not merged automatically.

**Scaling:** every 15 s, `cpu` and `inFlight`, highest result wins. Up at most double per 30 s, down at most 20% a minute. Missing numbers never shrink anything. Git owns the bounds, the scaler owns the number.

## 5. Promotion over installations

- `TargetSet`: a list of targets in groups, each group with its own pin.
- `Promotion` raises the pin of the next group after the previous one was healthy for the whole watch period. Raising a pin is a commit by a bot or a pull request, by policy of the group.
- One installation is the home of a run. It takes the role by writing to the run's branch. A push that is refused means somebody else was faster: read again.
- A home that was silent for 10 minutes can be replaced by any installation that the root configuration allows.
- Each installation uses its own credentials and may refuse a step. The home only asks.

## 6. GitHub

A GitHub App with: contents read, pull requests write, checks write, and contents write only for repositories where promotion commits. The private key lives in OpenBao; the courier signs the request token.

| Event | Result |
|---|---|
| Pull request opened or changed | each installation plans its targets and writes the result to the state repository. One of them posts a **single** check with all plans: "plans received: 2 of 3" |
| Comment | one, updated in place. Plan lines that lose data come first |
| Broken `target.yaml` | the check fails |
| Merge | plan again, compare, deploy, then write what happened next to what was planned |
| Plan got worse | replace and delete wait for a person, the rest deploys |

- Webhooks only make things faster. Every 60 s the open pull requests are read anyway. An installation without a public address works by reading alone.
- A pull request from a fork is never planned automatically, because planning reads real systems.
- Plans on public repositories show kinds and counts only, unless the repository is listed as "may show names".
- Limits are respected: at most 1 write per second and 400 per hour for the whole App, and waiting when GitHub asks for it.

## 7. Signed approval at the gate

1. The plan has a line that loses data. The operation is created in `WAITS_FOR_PERSON`.
2. `kermanich approve op-7f3a` fetches the content, shows the list, asks `ssh-keygen` to sign, and sends the signature. It can also be put into the pull request as a file, so the machine needs no access to the core.
3. The gate checks: signer known, allowed for this namespace, hardware rule, time, installation, plan hash, unused.
4. Immediately before the call, the object is read again. If it changed in a way that changes the loss, the signature no longer fits.

A final backup is taken first where the type can do it. Build 2 has no type that can, and the text to sign says "there will be no backup".

## 8. When things fail

| Failure | Result |
|---|---|
| Core stops in the middle of a rollout | the split stays. The step starts again with its full hold time |
| State repository unreachable | no new steps. Installations keep what they have |
| GitHub unreachable | merges wait, local `kermanich apply` is possible where allowed, and is marked as drift |
| Home disappears | another takes over after 10 minutes. Each step is decided once |
| An installation never answers | `unknown`, the run stops at its deadline and says who is missing |

## 9. Prior art read

| Source | Take | Do differently |
|---|---|---|
| Kubernetes `1218fe6f`: `pkg/controller/podautoscaler/replica_calculator.go:111-150`, `horizontal.go:421` | 10% tolerance, missing metrics never shrink | also looks at health |
| same: `pkg/controller/deployment/rolling.go` | arithmetic of extra and missing copies | per version, driven by a split |
| [GitHub: best practices for the REST API](https://docs.github.com/en/rest/using-the-rest-api/best-practices-for-using-the-rest-api) | limits, waiting, no parallel writes | – |
| Our prototype: `gitops.rs`, `rollout.rs` | home takeover, seven rollout rules | – |

| Atlantis `4e777771`: `server/events/working_dir.go:52-118` | plan what the branch will look like after the merge (`CheckoutMerge`), and look again whether the base moved (`MergeAgain`) | there, merging first is a setting and the apply comes before the merge. Here it is the only way, the merge orders the apply, and a plan that got worse since then waits |

Terraform core from 1.6 on stays closed for us.

## 10. End-to-end test

Three installations on one machine, `dev`, `eu`, `us`, each with its own core and VM; a local Git server; and once by hand a real GitHub repository.

1. A good version goes through 5%, 25%, 100% and becomes `stable`. No failed request.
2. Each of the five bad versions goes back by itself, and fewer than 10% of requests failed *(target)*.
3. `Promotion` takes a good version to all three. A bad one stops at `dev`, and `eu` and `us` never see it.
4. The home is killed in the middle of a run. Another finishes it, and no step runs twice.
5. Removing the database without a signature waits for good. A signature for another database is refused. The right one works, once.
6. A pull request shows one check with three plans. After the merge it shows what happened.
7. 1,000 simulated rollouts with crashes: none ends on a bad version.

## 11. Order of work and cut list

| Hours | Agent A | Agent B | Agent C |
|---|---|---|---|
| 0–2 | sdk messages | operations, claims | node: Envoy between services |
| 2–4 | workflow runs, rollouts in the simulator | approval and gate | node: numbers per version |
| 4–6 | `Promotion`, state repository | GitHub | scaling, rollouts on real nodes |
| 6–8 | end-to-end test and fixes, all three | | |

**Cut first when late:** scaling by `inFlight`, the revert pull request, automatic home takeover.
**Never cut:** tests 2, 3 and 5.

Size: 9,000–12,000 lines including tests *(estimate)*.

## 12. Decided while building

| Text above | What the code does | Why |
|---|---|---|
| a step adds copies, moves traffic, holds | after the last step the remaining copies are replaced in batches, then the watch begins | at 100% there is nothing left to split |
| a new version does not end the watch | it waits until the watch has ended. `kermanich rollout skip` ends it | otherwise the old version is replaced by one that nobody has judged |
| only a fresh, complete value continues | with fewer than 100 requests the hold lasts three times as long, then healthy copies are enough, and the rollout says so | a service that nobody calls could never be changed |
| – | nobody knows how *either* version does: a person is asked, after one hour it goes back | a fault of the numbers is not a fault of the version |
| – | without `checks`, 1% failed requests is the limit | a rollout without any limit judges nothing |
| a rejected version is never tried again | a version that differs only in its secrets counts as the same, unless the secrets were the only difference | rotation would try it again |
| – | only copies that started *again* speak against a version. New ones, after scaling or because a node is emptied, do not | 127 of 1,000 simulated worlds rejected a good version |
| – | a machine starts again during a rollout: failed requests count only from 15 s after everything that ran on it, for this service and for what it uses, is ready again (at most 10 minutes), and the time to prove itself begins anew. A database that falls over on a machine that stays up excuses nothing | on 2026-12-22 a good version was rejected with 1.38% because the shop was back 9 s before its database. Flagger 69b129fb (`pkg/controller/scheduler.go`) judges only while the old version is ready and after several bad looks; Argo Rollouts 0c1c2cd9 (`analysis/analysis.go`) has `initialDelay` and `failureLimit`. Both let a bad version serve longer |
| – | a version that could not be tested, because no copy could be started, is tried three times | the cause was elsewhere |
| – | secrets that a version was rejected for are not tried again either. `status` says so, and the next ones are | one wrong password was rolled out again and again |
| – | a way back that does not get on reports trouble after the deadline (or after three starts in vain). From then on a newer version begins at once, and `kermanich rollout retry` tries the newest one again | the old version may not work any more, for example after a job has changed its database |
| – | a newer commit in the middle of the replacement: the rollout under way is finished first. If that one does not get on, the newer one replaces copies in batches at once, without a first copy and steps | going back to the old version first would take away copies that serve |
| one commit per finished step | the same, with names of everything outside made from run and step | a repeated step finds what it made |
| an installation writes to the run's branch | each installation has its own branch per run and signs its commits. A foreign or unsigned file counts as missing | a push right for the repository is not a right to decide |
| the repository | its address has to be written the same way in every installation | it is part of the name of a run |
| a pull request is planned as it is | it is merged into the branch in our own mirror first, and that is planned. A conflict fails the check | the plan has to show what the merge button does |
| plan got worse: replace and delete wait | compared with the plan that people saw. Two pull requests that arrive at once were never seen together, so then every delete waits. A commit without a pull request is applied as before | who may push has decided |
| GitHub unreachable: merges wait | the same. The target says `Waits` and why | nobody can tell whether it was reviewed |
