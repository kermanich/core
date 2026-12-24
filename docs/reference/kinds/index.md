# Kinds

A kind is something you can describe in a file: a service, a disk, a database. Each has a page with an example and all of its fields. A program makes these pages from the same definitions that check your files.

| Group | Kinds |
|---|---|
| Programs | [Service](Service.md), [StatefulService](StatefulService.md), [NodeService](NodeService.md), [Job](Job.md) |
| Data | [Postgres](Postgres.md), [Volume](Volume.md), [Bucket](Bucket.md) |
| Settings and secrets | [Config](Config.md), [Secret](Secret.md), [Identity](Identity.md) |
| Network | [Route](Route.md), [Entry](Entry.md), [Domain](Domain.md), [Authority](Authority.md), [Zone](Zone.md), [NetworkPolicy](NetworkPolicy.md) |
| Watching | [Alert](Alert.md), [Telemetry](Telemetry.md) |
| Machines | [NodeGroup](NodeGroup.md), [Upkeep](Upkeep.md) |
| Changes over many places | [Workflow](Workflow.md), [TargetSet](TargetSet.md), [Promotion](Promotion.md) |
| Parts of other kinds | [Pod](Pod.md), [Check](Check.md), [Uses](Uses.md), [Step](Step.md), [End](End.md) |
| Files that are no objects | [Target](Target.md), [Namespace](Namespace.md), [Package](Package.md) |

## An object

```yaml
kind: Volume
name: uploads
spec:
  size: 20Gi
```

- `kind` says which page to read.
- `name` has small letters, digits and dashes, at most 63, and is unique for its kind in the namespace.
- Several objects in one file are divided by a line `---`.
- An unknown field is a mistake, and nothing of the file is applied. So a typing error cannot go unnoticed.

An object names another one of the same namespace as `Kind/name`, such as `Volume/uploads`.

## How to read a page

| Column | Meaning |
|---|---|
| Field | The way to it: `ports[].port` is the field `port` in each entry of the list `ports`. `volumes.*.size` is the field `size` below each name in `volumes` |
| Type | What fits there. A size is written `512Mi` or `20Gi`, CPUs `500m` (a half) or `2`, a time `30s`, `5m`, `1h` or `7d` |
| Default | What counts if you leave it out |
| A change | What happens if you change it later |
| Meaning | What it is for |

| A change | What happens |
|---|---|
| in place | It counts at once. Nothing is started again |
| new version | New copies replace the old ones, carefully, as the `rollout` says |
| restart | The program is started again |
| replaced by a new one | The object is made anew |
| moved over | The content goes to a new object, then the old one ends |
| refused | It cannot be changed. Make a new object |
| can only grow | A smaller value is refused |

`kermanich plan` always says what a change of yours would do.
