# core, build 3: ready for a real cloud

Status: built in the night of 2026-12-20, without an AWS account. Deviations are in section 11.

## 1. Scope

**In:** credential broker, call budgets per account, import of an account, drift, canonical files from live objects, type packages, the sweep for strays.
**Out:** the base resources on AWS (`Postgres` on RDS and others). They come after the concrete types have proven themselves.

## 2. Credential broker

- Part of the core, in a process of its own. Engines get credentials for one call and hold no keys.
- Two roles per account: **reader** for planning and drift, **writer** for `Perform`. Planning can never write, because it does not have the rights.
- Way in: OIDC federation with a token from the courier. For the first day, an IAM access key stored in OpenBao and used only to assume the two roles.
- The session name contains the operation ID, so CloudTrail shows which operation did what.
- `kermanich doctor aws` checks the rights and prints the missing ones as a policy.

## 3. Call budgets

- One budget per account, region and API group. It starts at 5 calls a second, grows slowly, and halves when AWS throttles.
- Order when it is tight: calls in progress, plans a person waits for, changes, drift, sweeps.
- A quarter of the known limit stays free for other users of the account.
- `kermanich status aws` shows use and waiting time. The measurements go to `LESSONS3.md`, because nobody could tell us these limits.

## 4. Import

```
kermanich import aws --account test --region eu-central-1 --to targets/aws-test
```

1. List every type that can be listed. Types without a list call are named in the report.
2. Read each object. Errors are collected: *n* found, *m* unreadable with the reason.
3. Replace identifiers of known objects by references.
4. Leave out defaults and what AWS made by itself, such as default VPCs and service-linked roles. Both are listed.
5. Write canonical files, grouped by tag or by VPC.
6. **Plan the result. It must be empty.** Whatever is not empty is a fault of ours and is listed per type.

Imported objects are in mode `observe`: read and compared, never written. `manage: true` in the target switches to writing, and that change is itself a plan.

## 5. Drift

- Events (EventBridge, if set up) only bring the next reading forward. Every object is read at least every 24 hours, spread over the day.
- A difference becomes a `Drift` entry. Policy per target: `report` (default after import), `correct`, or `pullRequest`.
- `correct` never replaces or deletes. A difference that needs that waits for a person.
- Five corrections of the same field within a day stop: two systems are fighting.

## 6. Sweep for strays

Once a day, list everything with our owner mark. An object that no row knows is reported with age and cost if known. It is never deleted automatically.

## 7. When things fail

| Failure | Result |
|---|---|
| Credentials expired or rights removed | `CannotTell`. No object is considered gone |
| AWS answers "not found" for an object that holds data | ask a person, after the waiting time |
| Region down | objects there wait, everything else continues |
| Throttled | slower, in the order of section 3. Never an error for the user |

## 8. Final test

The final test of build 3 is in [`aws/spec3.md`](https://github.com/kermanich/aws/blob/main/spec3.md). In addition, for the core alone: 100,000 simulated AWS objects, 24 simulated hours of drift checks within a budget of 5 calls a second, and no object older than its limit.

## 9. Prior art to read before coding

`kcc` `c49d1c67` for adoption and for how it records what it last wrote; OpenTofu `1e91994`, `internal/states/statemgr/lineage.go` and its `import` blocks, for what an import must not overwrite; AWS's own IaC generator, public documentation only. Record file and commit here.

## 10. Order of work and cut list

| Hours | Agent A | Agent B | Agent C |
|---|---|---|---|
| 0–2 | sdk, then type packages | broker, budgets | aws engine: read and list |
| 2–4 | import and canonical files | drift, sweep | aws engine: write through Cloud Control |
| 4–6 | import of the test account until the plan is empty | crash tests against AWS | verified types |
| 6–8 | end-to-end test and fixes, all three | | |

**Cut first:** grouping by VPC, events, cost of strays. **Never cut:** reader and writer separated, empty plan after import, `observe` as default.

Size: 5,000–7,000 lines including tests *(estimate)*.

## 11. As built

In `crates/control/src/cloud/`: `lend` (credentials), `budget`, `line` (who looks first), `import`, `drift`, `sweep`, `status`.

| Spec | Built |
|---|---|
| broker is part of the core | a program of its own in the `aws` repository, `kermanich-broker-aws`. Only the core's user may ask it |
| token from the courier, or a key from OpenBao | **missing.** The broker reads a key from a file or uses a web identity token |
| a quarter of the known limit stays free | AWS publishes no limits for Cloud Control. The budget starts at 5 a second, grows slowly and halves when throttled |
| import grouped by tag or VPC | cut. One file per service, split at 700 KiB |
| drift: events, `pullRequest` | cut. `report` and `correct` exist |
| sweep: cost of a stray | cut. Age and mark are reported |
| one target for one account and region | a target holds at most 10 MiB of files, roughly 100,000 small objects |

Added: objects never move to another account or region by an edit; an object in a cloud that vanished and held data is asked about.

**What the test with many objects changed:** an object waited for its turn while it held an old view of the store. With 20,000 objects that took 7.5 GB of memory. Now it waits in line before it reads anything, and what a person ordered goes before drift checks. The same was still true for calls: a turn kept its view while it waited for a place and for the answer. Now it lets the view go, reads again and asks the gate again. Whether the object is unchanged stays a condition of the write.

**Prior art read:** `kcc` `c49d1c67`, `pkg/lease/leaser/leaser.go`: "the last writer will win", so a mark is no lock. **Not read:** how `kcc` adopts, OpenTofu's `lineage.go`, AWS's IaC generator. An import only writes to a new folder, so it cannot overwrite anything.
