# TestPool

Test environments that are made ahead from a capture. Whoever takes one has it alone, and it is reset before anybody else gets it. Only in installations that were set up with `--test`.

## Example

```yaml
kind: TestPool
name: shop
spec:
  of: /test/shop
  capture: seeded
  ready: 2
  most: 6
  longest: 4h
  hosts: "{name}-{env}.test.example.com"
```

## Fields

All of them stand below `spec`. How to read the table: [Kinds](index.md#how-to-read-a-page).

| Field | Type | Default | A change | Meaning |
|---|---|---|---|---|
| `of` | text |  | in place | The namespace that was captured, such as /test/shop. It has to belong to the same target. Without it the namespace of the pool. |
| `capture` | text | **required** | in place | Its name, as `kermanich env captures` shows it. Another name replaces every environment as soon as nobody has it. |
| `ready` | number, 0 to 20 | `1` | in place | So many are kept ready for whoever comes next. |
| `most` | number, 1 to 50 | `4` | in place | Never more than this, whoever waits. |
| `longest` | time, such as `30s` | `4h` | in place | So long one person may have one, however often they renew it. |
| `hosts` | text |  | in place | Public names, such as `{name}-{env}.test.example.com`: the name of the Route and that of the environment. Needed if there is a Route. |
| `schedules` | true or false | `false` | in place | Jobs run at their times. Without it a job runs only when a test starts it. |

On the command line: `kermanich explain TestPool`. Version of this kind: 1.0.0.
