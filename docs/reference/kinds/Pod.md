# Pod

The containers of one copy. They share an address, are started together and end together.

## Example

```yaml
kind: Service
name: shop
spec:
  ports: [{port: 80, to: http, protocol: http}]
  pod:
    containers:
      main:
        image: registry.example.com/shop@sha256:…
        env:
          LOG_LEVEL: info
          MACHINE: {self: node}
        files:
          /etc/shop/settings.yaml: {data: {currency: EUR}}
        ports: {http: 8080}
        scratch:
          /var/cache/shop: {size: 1Gi}
        resources: {cpu: 250m, memory: 256Mi}
        checks:
          started: {http: /ready, within: 1m}
          ready: {http: /ready}
        stop: {grace: 20s}
```

## Fields

How to read the table: [Kinds](index.md#how-to-read-a-page).

| Field | Type | Default | Meaning |
|---|---|---|---|
| `containers` | by name: fields below | **required** | By name, at most 20, and exactly one of them is the main container. |
| `containers.*.image` | text | **required** | With its digest: registry.example/shop@sha256:… A tag alone is refused, because it can change. |
| `containers.*.role` | `main`, `sidecar`, `setup` | `main` | setup: runs to its end before the others start. sidecar: runs beside the main container. |
| `containers.*.after` | list: text |  | Setup and sidecar containers that must be there first. |
| `containers.*.command` | list: text |  | In place of the one in the image (`ENTRYPOINT`). |
| `containers.*.args` | list: text |  | In place of those in the image (`CMD`). |
| `containers.*.workdir` | text |  | Default: the one of the image. |
| `containers.*.user` | number from 0 or text |  | A number, or "user:group" as numbers. Default: the one of the image. Root is refused without `relax`. |
| `containers.*.env` | by name: text or true or false or number or fields below or {self: …} |  | Variables. A value is text, a number, true or false, `{from: Postgres/orders, key: host}`, or `{self: name}`. With `self`: name, address, node, cpu, memory. |
| `containers.*.files` | by name: fields below |  | Files by their full path. Each has either `data` or `text`. |
| `containers.*.files.*.data` | any data |  | Written as YAML or JSON, by the ending of the name. |
| `containers.*.files.*.text` | text |  | Written exactly so. |
| `containers.*.ports` | by name: number, 1 to 65535 or fields below |  | By name, such as `{http: 8080}`. For UDP `{dns: {port: 53, udp: true}}`. |
| `containers.*.scratch` | by name: fields below |  | Folders to write into, by full path. They are empty at the start and gone with the copy. |
| `containers.*.scratch.*.name` | text |  | Containers that give the same name share the folder. |
| `containers.*.scratch.*.size` | size, such as `512Mi` | `1Gi` | In memory no more fits in. On the disk the copy has one limit for all its folders: these sizes together, and 1Gi more for /tmp and the rest. Beyond it a write fails, as on a full disk. |
| `containers.*.scratch.*.memory` | true or false | `false` | In memory and not on the disk. |
| `containers.*.resources` | fields below |  | What one copy of this container gets. |
| `containers.*.resources.cpu` | CPUs, such as `500m` | `100m` | Reserved. More is used when the machine has it to spare. |
| `containers.*.resources.memory` | size, such as `512Mi` | `128Mi` | Reserved, and also the limit. At least 4Mi. |
| `containers.*.resources.cpuMax` | CPUs, such as `500m` |  | Never more than this. Default: no limit. |
| `containers.*.resources.processes` | number from 1 | `1024` | The most processes and threads. |
| `containers.*.checks` | fields below |  | How the machine sees whether the program works. |
| `containers.*.checks.started` | [Check](Check.md) |  | Until it is good, the other two wait. See `explain Check`. |
| `containers.*.checks.ready` | [Check](Check.md) |  | Only copies with a good answer get requests. See `explain Check`. |
| `containers.*.checks.stuck` | [Check](Check.md) |  | After so many bad answers the container is started again. See `explain Check`. |
| `containers.*.stop` | fields below |  | How it is asked to end. |
| `containers.*.stop.grace` | time, such as `30s` | `30s` | Between the signal and the end by force, at most 1h. That of the main container counts. |
| `containers.*.stop.signal` | text |  | Default: the one of the image, or SIGTERM. |
| `containers.*.relax` | list: fields below |  | Rules that this container cannot keep. |
| `containers.*.relax[].allow` | `root-user`, `writable-root` | **required** | root-user: runs as root, inside of its own range of users. writable-root: may write everywhere in its own copy of the image. |
| `containers.*.relax[].reason` | text | **required** | Why. It stands in the plan and in the history. |
| `identity` | fields below |  | Who the copies are for others. |
| `identity.as` | `Identity/name` |  | Default: the workload itself. |
| `identity.certificate` | true or false | `false` | tls.crt, tls.key and ca.crt in /run/identity, renewed there. |
| `identity.tokens` | list: fields below |  | Signed statements who it is, for others such as a cloud. At most 10, renewed in their files. |
| `identity.tokens[].audience` | text | **required** | Whoever checks it, such as sts.amazonaws.com. |
| `identity.tokens[].file` | text | **required** | A name in /run/identity. |
| `logins` | list: `Secret/name` |  | Logins for private registries, such as Secret/ghcr. |
| `processors` | list: `amd64`, `arm64` |  | Its images exist only for these, so it runs only on machines that have one of them. kermanich fills this in for images of its own. Without it the core looks at no processor. |
