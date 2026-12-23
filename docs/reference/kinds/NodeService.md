# NodeService

One copy of a program on every node that matches.

## Example

```yaml
kind: NodeService
name: log-shipper
spec:
  pod:
    containers:
      main:
        image: registry.example.com/shop@sha256:…
        args: [ship-logs]
        resources: {cpu: 50m, memory: 64Mi}
```

## Fields

All of them stand below `spec`. How to read the table: [Kinds](index.md#how-to-read-a-page).

| Field | Type | Default | A change | Meaning |
|---|---|---|---|---|
| `nodes` | fields below |  | in place | Which nodes. Default: all. |
| `nodes.labels` | by name: text |  | in place | All of these must be there. |
| `nodes.alsoClosed` | true or false |  | in place | Also machines that are closed for programs (`kermanich node close`). |
| `ports` | list: fields below |  | in place | Callers reach the copy on their own node. |
| `ports[].name` | text |  | in place | Default: the protocol. |
| `ports[].port` | number, 1 to 65535 | **required** | in place | The port that callers use. |
| `ports[].to` | text | **required** | new version | Name of a port of the main container. |
| `ports[].protocol` | `http`, `grpc`, `tcp`, `udp` | `tcp` | new version | With http and grpc each request goes to the copy with the least to do, failed ones are counted, and rollouts can look at them. With tcp and udp each connection goes to one copy. |
| `pod` | [Pod](Pod.md) | **required** | new version | The containers. See `explain Pod`. |
| `uses` | list: [Uses](Uses.md) |  | new version | What the program connects to. See `explain Uses`. |
| `update` | `overlap`, `replace` | `overlap` | in place | Whether the new copy starts before the old one stops. |
| `atOnce` | number or share, such as `25%` | `10%` | in place | Nodes that change at the same time, at least one. The first one goes alone. |
| `firstCopyFor` | time, such as `30s` | `1m` | in place | How long the first new copy must stay healthy alone. |

## Planned

These names are kept for later. A file that uses one is refused: `hostAccess`.

On the command line: `kermanich explain NodeService`. Version of this kind: 1.0.0.
