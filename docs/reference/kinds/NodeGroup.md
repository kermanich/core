# NodeGroup

Machines that kermanich makes in a cloud, lets join and removes again, one instance each.

> `class: aws` has only met a simulated AWS so far.

## Example

```yaml
kind: NodeGroup
name: workers
spec:
  class: aws
  machines: 3
  aws:
    type: t4g.small
    image: ami-0123456789abcdef0
    subnet: subnet-0123456789abcdef0
```

## Fields

All of them stand below `spec`. How to read the table: [Kinds](index.md#how-to-read-a-page).

| Field | Type | Default | A change | Meaning |
|---|---|---|---|---|
| `class` | `aws` | **required** | refused | Where the machines come from. aws: instances of EC2 in the account of the target. |
| `machines` | number, 0 to 50 | **required** | in place | How many. A smaller number empties the last machines one at a time, and then removes them. |
| `aws` | fields below | **required** | in place | The instances. A change applies to new machines only. |
| `aws.type` | text | **required** | in place | Such as t4g.small |
| `aws.image` | text | **required** | in place | An image with the agent, such as ami-0abc… |
| `aws.subnet` | text | **required** | in place | Its ID, or `{from: AWS::EC2::Subnet/a}`. It decides the zone. |
| `aws.role` | text |  | in place | Name for a role, one for each group, that kermanich makes for the machines, without any rights. With it they join by themselves; without it each one needs a token and a person. |
| `aws.securityGroups` | list: text |  | in place | Their IDs, or `{from: AWS::EC2::SecurityGroup/a}`. They have to let the machines of kermanich talk to each other. |
| `aws.spot` | true or false | `true` | in place | Spot instances that are stopped, not ended, when AWS takes them back. |
| `aws.disk` | size, such as `512Mi` | `20Gi` | in place | The disk of the system. |

On the command line: `kermanich explain NodeGroup`. Version of this kind: 1.0.0.
