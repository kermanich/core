# Coming from Kubernetes

Where the things that you know are here, what works differently, and what is missing. kermanich does not have the Kubernetes API. Your YAML files, Helm charts and operators do not run on it.

## What is what

| Kubernetes | Here |
|---|---|
| `Deployment` with its `Service` | [Service](../reference/kinds/Service.md): copies, address and rollout in one object |
| `StatefulSet` | [StatefulService](../reference/kinds/StatefulService.md) |
| `DaemonSet` | [NodeService](../reference/kinds/NodeService.md) |
| `Job`, `CronJob` | [Job](../reference/kinds/Job.md), with or without a `schedule` |
| Pod | A copy. It is described [below `pod`](../reference/kinds/Pod.md) and never alone |
| `Ingress`, Gateway API, ingress controller | [Route](../reference/kinds/Route.md) and [Entry](../reference/kinds/Entry.md). The proxy is part of every machine |
| `Service` of the type `LoadBalancer`, MetalLB | [Entry](../reference/kinds/Entry.md) with an address that moves, or with BGP |
| `ConfigMap` | [Config](../reference/kinds/Config.md). A change rolls out to the programs by itself |
| `Secret`, External Secrets | [Secret](../reference/kinds/Secret.md). The value is never in Git, and lies in OpenBao |
| `PersistentVolumeClaim`, StorageClass, CSI | [Volume](../reference/kinds/Volume.md), with `class: ceph` or `aws` if it should not lie on the machine |
| `NetworkPolicy` | [NetworkPolicy](../reference/kinds/NetworkPolicy.md). A new installation is closed from the start, and `uses` opens what is needed |
| Namespace | A path such as `/shop/test`. What counts for `/shop` counts below it |
| RBAC | [Four roles](../operate/people.md) in a namespace. Roles of your own do not exist |
| `ResourceQuota` | `kermanich limit set /shop --memory 16Gi` |
| `HorizontalPodAutoscaler` | `scale` in the Service |
| `PodDisruptionBudget` | `maxDown` in the Service |
| Service mesh with mTLS | Traffic between machines is encrypted. Proof of who calls: `identity` |
| Kustomize: base and overlay | [Package and target](../develop/packages.md) |
| Argo CD, Flux | Built in: the core reads Git by itself |
| Argo Rollouts | `rollout.steps` in the Service |
| cert-manager | `Domain` and `Authority`, over port 80 or through your DNS: Route 53, Cloudflare, or a server that takes signed changes. [Tried only with simulated services](../operate/certificates.md) |
| etcd, `kubeadm` | Members, `kermanich setup` |
| `kubectl apply`, `get`, `describe`, `logs`, `exec` | `kermanich apply`, `get`, `why`, `logs`, `exec` |
| `kubectl port-forward` | `kermanich connect Service/shop`, also to a database. It ends by itself after 8 hours |

## The same program

```yaml
kind: Service
name: shop
spec:
  copies: 3
  ports:
    - {port: 80, to: http, protocol: http}
  pod:
    containers:
      main:
        image: registry.example.com/shop@sha256:5b0da975d434fb4475a57a353c505122dffbe8b066b7414a3a4391e20bc41028
        ports: {http: 8080}
        resources: {cpu: 100m, memory: 128Mi}
        checks:
          ready: {http: /ready}
  uses:
    - {ref: Postgres/orders, as: DB}
---
kind: Route
name: shop
spec:
  hosts: [shop.example.com]
  to: Service/shop
```

There are no labels and no selectors: an object names another one directly. A mistake in a name is found before anything is applied.

## What will surprise you

- **An image needs its digest.** A tag alone is refused, because it can point to something else tomorrow.
- **Root in a container is refused**, unless you allow it with a reason.
- **Memory has one number**, which is reserved and is also the limit. So a machine is never overbooked, and nothing is evicted.
- **Losing data needs a [signature](../operate/approvals.md).** Removing a `Volume` from a file deletes nothing by itself.
- **A removed folder deletes nothing.** Its objects go on and are only no longer looked after.
- **A dead machine:** a program with a disk there waits for a person. It is never started a second time on a guess.
- **`plan` before `apply`**, as with Terraform. It says what happens to running copies.
- **No CNI, CSI or ingress controller to choose.** Network, disks and proxy are built in, and cannot be exchanged.

## What is missing

- **Objects of your own (CRD) and operators.** There is no way to add a kind. What an operator did for you, such as a database cluster, you run yourself.
- **Ready-made packages of other people's programs.** There is no Helm and no list to choose from. A package here is a folder in your own repository.
- **Other clouds than AWS**, and what we do there has mostly met a simulated AWS so far.
- **GPUs** and other devices (planned).
- **Routes** by method, header or query, rewriting, limits for callers and sticky sessions (planned).
- **Access to the machine** from a container, such as its network or its folders (planned for `NodeService`). So many agents for monitoring do not run.
- **Many years of use by others.** Kubernetes has that, and this has not.

## One program in many places

What you do with a Kustomize overlay, a target does here: it takes a package, and writes only what is different in this place. Same kind, same name, and the fields are put together. [One package, several places](../develop/packages.md) has an example with a test and a production.

Unlike in Kustomize, lists are always replaced whole, and there are no patches by path. The values of a Helm chart are [parameters](../develop/packages.md#rules-for-parameters) here: declared with a type, set once per target, and put in as values and not as text. There are no conditions and no loops.

## How to move

1. Set up kermanich on [machines of its own](../operate/plan.md), beside the old cluster. Not on the same machines: both want the ports, the firewall and the disks.
2. Begin with one service without data. Write its files by hand, look at `kermanich plan`, and apply.
3. Let the old cluster and the new one run it at the same time, and move the callers over by DNS or in your load balancer.
4. Databases last, with a dump or a replica that you set up yourself.
5. Keep the old cluster until you have seen a bad day here. [Pull a plug](lose-a-server.md).

There is no program that translates Kubernetes files.
