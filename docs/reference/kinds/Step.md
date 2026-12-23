# Step

One entry of `steps` in a Workflow. It does exactly one of raisePin, operation, check, wait, ask, run and call. `$name` stands for an input or for the result of an earlier step.

## Example

```yaml
kind: Workflow
name: report
spec:
  inputs:
    month: {type: text}
  steps:
    - id: make
      deadline: 1h
      run: {job: Job/report, parameters: {month: $month}}
    - id: look
      after: [make]
      deadline: 2d
      ask: Is the report right?
```

## Fields

How to read the table: [Kinds](index.md#how-to-read-a-page).

| Field | Type | Default | Meaning |
|---|---|---|---|
| `id` | text | **required** | Letters, digits and `-`. |
| `deadline` | time, such as `30s` | **required** | Longest time for this step. |
| `after` | list: text |  | Earlier steps that must have ended. |
| `onFailure` | `stop`, `goOn` | `stop` | stop: the run ends as failed. goOn: the steps after it start all the same. |
| `forEach` | fields below |  | Once for each entry. `$item` or `$group` stands for it. Either `groups` or `items`. |
| `forEach.groups` | list: text |  | Names of groups of a TargetSet. |
| `forEach.items` | list: text |  | Any words. No one twice. |
| `forEach.atOnce` | number from 1 | `1` | How many of them run at the same time. |
| `raisePin` | fields below |  | Writes a new commit into the pin of a group of targets. |
| `raisePin.targets` | text |  | Default: the only TargetSet of the namespace. |
| `raisePin.group` | text |  | Default: the entry of `forEach`. |
| `raisePin.to` | text | **required** | The commit. |
| `operation` | fields below |  | Starts an operation of an object and waits for it. |
| `operation.on` | text | **required** | Such as Postgres/orders. |
| `operation.name` | text | **required** | Such as rotate. |
| `check` | fields below |  | Goes on when something has been healthy for a time. |
| `check.health` | text |  | group/\<name> of a TargetSet, or an object. |
| `check.targets` | text |  | Default: the only TargetSet of the namespace. |
| `check.at` | text |  | The commit that the group must be at. Default: the one that an earlier step has raised. |
| `check.for` | text | **required** | A time such as 30m, or `$name`. |
| `wait` | text |  | A time, such as 30m. |
| `ask` | text |  | A question that a person answers. |
| `run` | fields below |  | Starts a Job and waits for its end. |
| `run.job` | text | **required** | Its name with the kind, such as Job/smoke. |
| `run.parameters` | by name: text or true or false or number |  | Values for the `parameters` of the job. `$name` works here too. |
| `call` | fields below |  | The steps of another Workflow, at most 4 deep. |
| `call.workflow` | text | **required** | Its name with the kind, such as Workflow/release. |
| `call.inputs` | by name: text or true or false or number |  | Values for its `inputs`. |
