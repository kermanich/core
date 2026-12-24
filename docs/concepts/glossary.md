# Glossary

Words as these pages use them. In brackets: what comes near to it in Kubernetes (K) or Terraform (T).

## A – C

**Agent** – The program of kermanich on every machine. It makes there what the core orders. (K: kubelet with the container runtime, CNI, CSI and kube-proxy in one)

**Apply** – Make true what the files say. (K, T: apply)

**Approver** – A person whose signature allows that data is destroyed.

**Backup server** – A machine outside of the installation that keeps [the backups of databases](../operate/backup-server.md), with their older versions. No database uses it yet (planned).

**Capture** – The state of a namespace with its disks, held as the beginning of [test environments](../develop/test.md).

**Check** – A question to a program, again and again: do you work? (K: probe)

**Class** – Which way of doing it an object takes, such as `ceph` for a volume.

**Console** – The web pages of an installation.

**Copy** – One running instance of a program, with an address of its own. (K: pod)

**Core** – The program that decides. It runs on members. (K: control plane)

**Courier** – The program that hands out secrets.

## D – K

**Drain** – Empty a machine: its programs go to others. (K: drain)

**Drift** – Something is not as the files say, because somebody changed it outside. (T: drift)

**Entry** – Where requests from outside arrive. (K: Gateway, or a Service of the type LoadBalancer)

**Environment** – A copy of a whole namespace that one test has for itself. It is reset before the next test gets it.

**Gate** – The one place in the code that every delete goes through.

**ID** – What kermanich knows a target, a namespace or a machine by. It never changes, a name can.

**Installation** – One or several machines with one common store and one name. (K: cluster)

**Key, recovery** – On paper. Opens OpenBao and the backup when all machines are gone.

**Kind** – What sort of object it is, such as `Service`. (K: kind, T: resource type)

## L – O

**Leader** – The member that gives the orders now. If it is gone, another one becomes it.

**Limit** – The most that a namespace may take. (K: ResourceQuota)

**Lost** – A machine that neither the core nor its neighbours have heard of for 30 seconds. It may still run.

**Machine** – A server, real or virtual, with an agent. In commands `node`. (K: node)

**Majority** – More than half of the members. Without it nothing can be changed.

**Member** – A machine with a core and a part in the store. (K: control plane node with etcd)

**Namespace** – A place in a tree, such as `/shop/live`. (K: namespace, but there it is flat)

**Object** – One thing that should exist, with a kind and a name. (K: object, T: resource)

**Operation** – One piece of work that somebody or a plan has ordered, with a state. It can wait for a signature.

## P – R

**Package** – A folder with objects that several targets share. (K: Helm chart or Kustomize base, T: module)

**Parameter** – A value that a package asks each target for. (K: Helm value, T: variable)

**Pin** – The commit at which a target takes a package.

**Plan** – What would change, without a change. (T: plan)

**Pool** – Of a machine: the room on its disks from which volumes are made. For tests: [environments that are made ahead](../develop/test.md#2-make-a-pool).

**Proxy** – Envoy, started by kermanich. Carries requests from outside, and `http` and `grpc` between programs.

**Quiet** – An alert that is not sent for a while, because somebody knows of it.

**Retire** – Take out for good: a member, or a whole target.

**Role** – What somebody may do in a namespace.

**Rollout** – The way from one version of a program to the next.

**Route** – Which name and path leads to which service. (K: Ingress, HTTPRoute)

## S – Z

**Signature** – Proof that an approver has seen what gets lost, and wants it.

**Snapshot** – An earlier state of a volume, on the same disk. No backup.

**Stable** – A version that was healthy for the whole time of watching.

**Store** – What the core knows, the same on every member. (K: etcd, T: state)

**Target** – A folder that is applied as a whole to one namespace of one installation. (K: an Application of Argo CD, T: root module with its state)

**Uses** – In a program: which other objects it needs. Network, passwords and order follow from it.

**Volume** – A place for files that stays when the program goes. (K: PersistentVolumeClaim)

**Zone** – Machines that can fail together, such as a room or a power line.
