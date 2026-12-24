# StatefulService

Numbered copies of a program. Each keeps its name, address and disks when it restarts. Never two of one number.

> It holds data. Deleting it, or a change that loses some of it, waits for a [signature](../../operate/approvals.md).

## Example

```yaml
kind: StatefulService
name: queue
spec:
  copies: 3
  ports:
    - {port: 4222, to: client}
  pod:
    containers:
      main:
        image: registry.example.com/shop@sha256:…
        env: {NAME: {self: name}}
        ports: {client: 4222}
        resources: {cpu: 200m, memory: 512Mi}
        checks:
          ready: {tcp: true}
  volumes:
    data: {size: 10Gi, mount: /data}
```

## Fields

All of them stand below `spec`. How to read the table: [Kinds](index.md#how-to-read-a-page).

| Field | Type | Default | A change | Meaning |
|---|---|---|---|---|
| `copies` | number, 0 to 1000 | `1` | in place | How many copies run. |
| `ports` | list: fields below |  | in place | What callers of the whole set use. Each one leads to a named port of a container. |
| `ports[].name` | text |  | in place | Default: the protocol. |
| `ports[].port` | number, 1 to 65535 | **required** | in place | The port that callers use. |
| `ports[].to` | text | **required** | new version | Name of a port of the main container. |
| `ports[].protocol` | `http`, `grpc`, `tcp`, `udp` | `tcp` | new version | With http and grpc each request goes to the copy with the least to do, failed ones are counted, and rollouts can look at them. With tcp and udp each connection goes to one copy. |
| `pod` | [Pod](Pod.md) | **required** | new version | The containers. See `explain Pod`. |
| `uses` | list: [Uses](Uses.md) |  | new version | What the program connects to. See `explain Uses`. |
| `volumes` | by name: fields below |  | in place | Disks of each copy. They stay with its number. |
| `volumes.*.size` | size, such as `512Mi` | **required** | can only grow | Of each copy. It can only grow. |
| `volumes.*.mount` | text | **required** | new version | Path in the container. |
| `volumes.*.container` | text |  | new version | Default: the main container. |
| `volumes.*.class` | `ceph` |  | refused | As in a Volume. Without it on the machine of the copy. With ceph the copy can go to another machine, once it is certain that the old one is off. |
| `volumes.*.ceph` | {cluster: …} |  | refused | Only for the class ceph. |
| `volumes.*.ceph.cluster` | text | `main` | refused | Its name in `kermanich storage ceph list`. |
| `volumes.*.filesystem` | `ext4` | `ext4` | refused | For now only this one. |
| `volumes.*.keepAfterDelete` | time, such as `30s` | `7d` | in place. Less loses time to undo a delete, so a person signs | So long `kermanich undelete` brings it back after a delete, and so long it takes its place. |
| `volumes.*.snapshots` | fields below |  | in place | As in a Volume, for the disk of each copy. |
| `volumes.*.snapshots.every` | time, such as `30s` | **required** | in place | How often one is made, such as 1h. |
| `volumes.*.snapshots.keep` | time, such as `30s` | **required** | in place. Less loses older snapshots, so a person signs | How long each one stays, such as 2d. |
| `volumes.*.backup` | fields below |  | in place | As in a Volume, for the disk of each copy. |
| `volumes.*.backup.every` | time, such as `30s` | **required** | in place | How often one is made, such as 24h. At least 1h. |
| `volumes.*.backup.keep` | time, such as `30s` | **required** | in place. Less loses older backups, so a person signs | How long each one stays, such as 30d. |
| `maxDown` | number, 1 to 1000 | `1` | in place | Copies that may be down at a time, whatever the reason. |
| `start` | `together`, `oneByOne` | `together` | in place | Order of the very first start. After a power cut all start together. |
| `spread` | `machine`, `zone` |  | in place | Where the disks of new copies should lie apart, `machine` if nothing is said. Disks that are there stay. |

## Planned

These names are kept for later. A file that uses one is refused: `questions`, `move`, `order`.

## Operations

`kermanich operate StatefulService/<name> <operation>` starts one.

| Operation | What it loses |
|---|---|
| `replace` | what only the copies on machines that a person confirmed dead had, so a person signs |

On the command line: `kermanich explain StatefulService`. Version of this kind: 1.0.0.
