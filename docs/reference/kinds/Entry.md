# Entry

Where requests from outside arrive. A machine has one named `public` by default.

> `class: aws` has only met a simulated AWS so far.

## Example

```yaml
# One address that moves to another machine when its machine fails.
kind: Entry
name: public
spec:
  addresses: [192.0.2.10]
  announce: {l2: {}}
```

## Fields

All of them stand below `spec`. How to read the table: [Kinds](index.md#how-to-read-a-page).

| Field | Type | Default | A change | Meaning |
|---|---|---|---|---|
| `httpPort` | number, 1 to 65535 | `80` | in place | Where plain HTTP arrives, on every machine of the Entry. |
| `httpsPort` | number, 1 to 65535 | `443` | in place | Where HTTPS arrives, on every machine of the Entry. |
| `allow` | list: text |  | in place | Namespaces whose Routes may attach, such as `/shop`, with everything below them. Without the list: all. An empty list: nobody. |
| `addresses` | list: text |  | in place | Free addresses. With `announce.l2` each one is on one machine and goes to another when that one fails; with `announce.bgp` all machines have all of them. Needs `announce`. |
| `nodes` | {labels: …} |  | in place | Which machines take requests from outside: only they may have the addresses, and only they get the keys of certificates. Default: all. |
| `nodes.labels` | by name: text |  | in place | All of these must be there. |
| `announce` | fields below |  | in place | How callers find the machine that has an address. Either l2 or bgp. |
| `announce.l2` | fields below |  | in place | The machines settle it among themselves with VRRP, for one flat network. Write `l2: {}`. |
| `announce.l2.firstNumber` | number, 1 to 255 | `200` | in place | Number of the first address in VRRP. The next ones follow. No other router in the network may use one of them. |
| `announce.l2.preempt` | true or false | `false` | in place | An address goes back to the first machine in the order when that one works again. That breaks connections. |
| `announce.bgp` | fields below |  | in place | Every machine announces the addresses to your routers, which spread the callers. The routers have to know the machines as neighbours. |
| `announce.bgp.asn` | number, 1 to 4294967294 | **required** | in place | Number of our own autonomous system, for example 64512. |
| `announce.bgp.peers` | list: fields below | **required** | in place | The routers. Each one is in a network of the machines. |
| `announce.bgp.peers[].address` | text | **required** | in place | Address of the router, such as 10.0.0.1. |
| `announce.bgp.peers[].asn` | number, 1 to 4294967294 | **required** | in place | The router's autonomous system. |
| `announce.bgp.bfd` | true or false | `true` | in place | A lost machine is noticed after about 1 s and not after 9 s. The router has to do it too. |
| `class` | `aws` |  | in place | Who brings the requests to our proxies. Without it callers reach the machines themselves; aws puts a network load balancer in front. |
| `aws` | fields below |  | in place | Only for the class aws. The objects live in the account of the target. |
| `aws.vpc` | text | **required** | refused | Its ID, or `{from: AWS::EC2::VPC/main}`. The machines have to be in it. |
| `aws.subnets` | list: text | **required** | in place | At least two in different zones. The balancer stands in them. |
| `aws.internal` | true or false | `false` | refused | Reachable only from inside the network. |
| `aws.callers` | list: text | `["0.0.0.0/0"]` | in place | Ranges of addresses that may connect. |
| `aws.machines` | list: text |  | in place | Security groups of the machines. Each one gets a rule that lets this balancer in, and only it. Without this somebody has to make the rules. |

## Planned

These names are kept for later. A file that uses one is refused: `tcpPorts`.

On the command line: `kermanich explain Entry`. Version of this kind: 1.4.0.
