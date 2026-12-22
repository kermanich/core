# Base resources whose class is `aws`

`Entry` and others can leave their work to AWS. On 2026-12-21 the `Bucket` and the records of a `Domain` were tried in a real account (section 9). The `Entry` has run **against the simulated AWS only**, apart from its security group and target groups.

## 1. How a class works

The controller of the base resource describes ordinary `AWS::…` objects as its parts, as the Postgres engine makes a `Volume` and a `Service`. It calls nothing itself (`crates/control/src/builtin/aws`).

- Plan, drift, owner tags, budgets and the gate treat the parts like objects from a file. A part that holds data goes only with a signature.
- What AWS decides (names, addresses, IDs) the parent reads from the `status` of its parts.
- Parts live in the account of the target. `class: aws` in a target without `aws:` in `target.yaml` fails the plan.
- The plan has a line for each part that will be made, and for each part that goes with a deleted parent.
- The class cannot be taken away from an object. Remove the object.
- An installation that was upgraded has to finish that first (`kermanich upgrade finish`), because a core of release 0.1 knows no such parts.

## 2. `Entry`: a network load balancer

```yaml
kind: Entry
name: public
spec:
  class: aws
  aws:
    vpc: {from: AWS::EC2::VPC/main}        # or an ID
    subnets: [subnet-…, subnet-…]          # at least two, in different zones
    callers: [0.0.0.0/0]                   # who may connect. Default: everybody
    internal: false
```

| Part | Why |
|---|---|
| `AWS::EC2::SecurityGroup/<name>-callers` | ports 80 and 443 for `callers`. A balancer that starts without a group can never get one |
| `AWS::ElasticLoadBalancingV2::LoadBalancer/<name>` | type `network`, passes connections on. Its name is what callers use, so deleting it needs a signature |
| two `TargetGroup`, two `Listener` | TCP 80 and 443 to `httpPort` and `httpsPort` of the machines |

`status` has `address` (the DNS name), `zone` (for an alias record), `securityGroup`, `machines` that serve, `left` with the reason for each machine that does not, and `warning`.

**The address of the caller stays.** The target groups set `preserve_client_ip.enabled`, so our proxy sees the caller as the other end of the connection. The other way is proxy protocol v2. With that, the proxy believes whoever reaches its port, and has to know which connections bring the header. The price of our way: the machines have to be in the same VPC or a peered one in the region, and a machine cannot reach itself through the balancer.

**The machines have to let the balancer in.** Their security groups belong to whoever made the machines. A rule for `status.securityGroup` on the ports of the proxy is enough, also with the caller's address kept.

**Which machines get callers.** All that are not drained, closed for programs, blocked or lost, at the private address that their agent reports. A change is seen at once through the store. An empty list is never written because something is not known:

- A machine that has not said its address keeps the one that was used before.
- If no machine at all is known to be well, the list stays as it was, with a `warning`. The balancer checks the machines itself.
- Before the first machine is known, nothing is made.

Silent and unreachable machines stay: their proxy may work all the same.

**Not built:** fixed addresses (`SubnetMappings`), IPv6, HTTP/3, access logs, a second `Entry`, choosing machines by label, waiting with a drain until the balancer has let go.

## 3. `Domain`: a public name on Route 53, and its certificate

```yaml
kind: Domain
name: shop
spec:
  dnsName: shop.example.com
  visibility: public
  class: aws
  to: Entry/public                         # an Entry of the class aws
  aws: {zone: Z0123456789}                 # or {from: AWS::Route53::HostedZone/main}
  certificate:
    from: acme
    authority: letsencrypt-staging         # the default. `letsencrypt` for real ones
    agreeToTerms: true                     # you accept the terms of this authority
```

### Records

| Part (`AWS::Route53::RecordSet`) | Content |
|---|---|
| `<name>` | `A`, an alias to the balancer of the `Entry` |
| `<name>-mark` | TXT at `_kermanich.<dnsName>`: installation and object. For people who look into the zone. It gives nobody a right to delete |
| `<name>-proof` | TXT at `_acme-challenge.<dnsName>`, from the first order on. It stays between renewals, so a renewal deletes nothing |

- **Claim.** A second `Domain` with the same name fails in the plan, in every namespace. `kermanich share zone` decides who may use a zone, as for internal names.
- **A record of somebody else is never taken over.** Creating it fails with `NameTaken`, and `adopt:` is the way to take it.
- **Never empty.** While the `Entry` says no address, the last answer stays, with a `warning`.
- **Order of the end.** The `Entry` waits until no `Domain` leads to it.
- **The brake** is the gate: deletions beyond its limits wait for a person.

### Certificates

The core speaks ACME with the authority (`crates/acme`), and the courier does everything with a key:

| Who | Has | Does |
|---|---|---|
| core | order, chain, dates (table `certificates`) | HTTPS to the authority, the record |
| courier, without a network | nothing | makes keys in OpenBao, signs requests to the authority with the account key, makes signing requests. A key made for one use is refused for the other |
| node | key and chain of the names that it serves, readable for root | gets the key in an envelope, as a secret, and gives both to its Envoy |

- One account for each authority and installation. Each order has a new key.
- An order is an address at the authority. Every step reads there how far it is, so a kill costs one order at most.
- It is renewed when a third of its life is left: 30 of 90 days. The old one serves until the new one is there.
- After a failure: 5 minutes, then twice as long each time, up to 12 hours. A changed authority is asked at once. Let's Encrypt refuses a name after five failed checks in an hour, and this makes four.
- A route gets the certificates of `Domain` objects in its own namespace. Its other hosts keep one that the node signs. While a machine cannot fetch a key, it goes on with the certificate before, or with one of its own, and says `ALERT` in its log.
- Every machine has a proxy, so the key goes to every machine.
- Which authorities exist is fixed in the program. A file cannot name an address, because the core would then call whatever somebody writes there.

**Not built:** wildcards, HTTP-01, a second authority as a fallback, Renewal Information (RFC 9773), CAA records, a zone only for validation (`_acme-challenge` as a CNAME), names whose DNS is elsewhere, IPv6, other records such as MX, `adopt` on the `Domain` itself.

## 4. `Bucket`: S3

```yaml
kind: Bucket
name: media
spec:
  class: aws
  versions: {keep: 30d}       # default: old versions stay for ever
  abortUploadsAfter: 7d
```

| Part | Content |
|---|---|
| `AWS::S3::Bucket/<name>` | all four blocks against public access, no rights on single objects (`BucketOwnerEnforced`), versions on, and a rule that removes unfinished uploads. AWS encrypts by itself |
| `AWS::S3::BucketPolicy/<name>` | refuses every request without TLS |

- `status` and the connection have `bucket`, `endpoint` and `region`. **They have no credentials**: a program needs rights from somewhere else, such as the role of its machine, until `Identity` works with AWS.
- A change that lets AWS delete old versions (a first or a shorter `versions.keep`) is a loss: it waits for a signature.
- Deleting a `Bucket` needs a signature, and AWS refuses while something is in it. Nothing here empties a bucket. `kermanich run AWS::S3::Bucket/<name> empty` does, after a signature of its own.
- The name is made by us and is in `status`, because names of buckets exist once in the world.

**Not built:** `access`, `lock`, `expire`, `quota`, `public`, `copyFrom`, our own proxy in front, other classes. A file that names them is refused.

## 5. `Volume`: a disk of EBS

`class: aws` makes a disk that is not tied to a machine. It has LUKS and a key of its own like a local one, and follows its program to other machines **of the same zone**.

| Part | From |
|---|---|
| `AWS::EC2::Volume` | `size` and 16 MiB for LUKS, rounded up to GiB, and `aws: {type, iops, throughput}`. `gp3` is usual |
| `AWS::EC2::VolumeAttachment` | the machine that the placement chose |

**Machines.** A machine can have such disks when a person gave it two labels: `ec2-instance: i-…` and `zone: eu-central-1a`. Nothing else makes a machine one of EC2, because the label also says which instance may be stopped. Two machines with the same instance get no disk. A machine takes 20 disks, or the number in the label `ec2-disks`. The zone is chosen with the first machine and stays.

**On the machine.** The agent (feature `ebs`) finds the disk by the serial number of the NVMe device. It makes a file system only if the core says that the disk never had one, and only if the disk can be read and is blank. While it does so, the LUKS label is `new-<id>`, and `vol-<id>` when it is complete, so an attempt that was cut off is known. Anything else on a disk is left as it is and reported. A blank disk that had content is `Missing`, and a person is asked.

**Moving.** The disk leaves a machine that is drained, lost, blocked or whose labels changed, in this order: no copy writes to it, the agent is told to let go, the attachment goes, another machine is chosen, the disk is attached there. The attachment goes only with one of two proofs, read right before the call:
1. The agent says that the disk is unmounted and closed, as the answer to exactly this order.
2. AWS says that the instance is `stopped` or `terminated`.

"Not found", silence, time and `confirm-dead` are no proof. There is no detach by force.

**Stopping a machine** is the third way, and makes the second proof. It is **asked of a person by signature and not named in a plan**: a machine that falls silent is not part of any change of files, so no plan would show it. The question names the instance and the machine. Only the instance in the label of a machine of this installation can be stopped, never by force (`Force` of `StopInstances`). Machines without the label are refused.

With a proof, taking off the attachment needs no signature. The data types say that this can lose what was not written yet, and that is what the proof excludes.

**Growing** works while the program runs. AWS allows four changes of one disk in 24 hours, one after the other. After that the Volume says so and tries again, and the program goes on with the old size. It never gets smaller.

**Deleting.** Two signatures: the first takes the disk off its machine, and `keepAfterDelete` begins. The second, when that time is over, deletes the disk in AWS. The key goes last.

**Refused in the plan:** `snapshots` and `from` (no EBS snapshots yet), `mode: shared`, disks of a `StatefulService`, a local disk that becomes one of EBS, and sizes and speeds that EBS does not have.

**Limits.** A disk does not move because its machine is full. A disk cannot change its zone. Between the last reading `stopped` and the detach somebody could start the instance by hand.

## 6. `NodeGroup`: machines of EC2

Built in `core/crates/control/src/builtin/aws/group.rs`, with `NodeGroup` in `sdk/crates/types/definitions/node-group.yaml`. Only the class `aws`.

**Parts.** A launch template `kermanich-<group>` and one `AWS::EC2::Instance` for each machine, `<group>-1` to `<group>-n`, so that we choose which one goes. No Auto Scaling group: it would choose by itself. The template asks for IMDSv2 only, an encrypted gp3 disk for the system, and by default spot as `persistent` with `stop` on interruption, so that disks stay. The subnet decides the zone. A changed template applies to new machines only: an instance that exists keeps its spec, as replacing it would be a delete.

**Shrinking**, when the number in the file gets smaller. Highest number first, and one at a time: the next waits until the last is gone.
1. If the instance is still being made and AWS has not said which it is, it waits.
2. A machine that hosts a member of the core stays, with that text. A member and the node beside it have different keys, so the addresses decide: what the agent says, and the private and public address that AWS gives, against the addresses of the members. A machine without a key came over the socket of a core and counts as one. If it cannot be told, the machine stays as well: no member is known, no address of the machine is known, or a member names only a loopback address.
3. If another machine of the group is lost or barred, or is being emptied by somebody else, it waits.
4. It is drained, by `NodeGroup/<name>`, and waits until no copy and no volume is left on it.
5. It is taken off the list of machines, and in the same write the core keeps a row in `gone_machines`: instance, node, group, drained, key, addresses, time. Everything above is read again in that write.
6. Only then the instance part retires, and goes past the gate like every other part.

The plan names the instances that would go, and the machine that is emptied first.

**Deleting without a signature.** **Decided by the owner on 2026-12-21:** a cloud machine may be deleted without a signature only if all four hold: a machine group created it, it has been drained, it holds no volume, and it is off the list of machines. Every other deletion of a machine still needs a signature. `AWS::EC2::Instance` counts as holding data, so without the exception each delete waits for a signature.
- The exception is in `gate.rs`, in one place: `MachineFacts::all_hold`. It waives the signature for the loss and the brake for many deletes, nothing else: no plan, a detached target or a delete that the plan did not expect still stop it. The driver collects the facts from the view at each ask of the gate, that is right before the call too (`group::facts`).
- Each fact is `Option<bool>`. Missing, empty or unreadable means `None`, and `None` means a signature.
- **Created by a group**: the instance is a part of a `NodeGroup` of the class `aws` (parts are never adopted), the handle of the call is the one the engine's own create gave (or removed, for the last step), and AWS shows our owner tag (`marked` in the status, which the engine sets). Never the tag or the name alone.
- **Drained** and **off the list**: from the `gone_machines` row and the list of machines, read again. A machine that never joined has no such row.
- **Holds no volume**: no `VolumeRow` on that node that is not destroyed or that has snapshots (local volumes, the trash and snapshots all live there), and no disk attached besides its own, as `DescribeInstances` shows when the engine reads the retiring instance. That count includes disks that kermanich does not know. If it cannot be read, it is unknown.
- **Not a member of the core**: the key and addresses in the same row against the members as they are now, so a member that came later counts too. And **the group shrinks**: it is wanted, the instance retires, and its number is above the number in the file. Deleting the group, `retire: true`, or a file without the group do not use the exception.
- The engine looks once more right before `DeleteResource`, when the core said that the exception applies (`Machine.free`): `DescribeInstances` again, and it refuses with `NeedsSignature` if a disk is attached or the instance is not shown. A disk that comes between the gate and the call is caught there.
- A signature that was asked for stays asked for, also when its reason is gone.

Tests: `gate::tests::a_group_deletes_its_machine_only_when_all_hold` (each condition false or unknown on its own, and what is not waived), `aws/crates/trial/tests/group.rs` (shrinking without signatures, a restart in the middle, an unknown disk, a machine that never joined, a machine of the core and one where it cannot be told, another machine that is lost or that a person empties, deleting the group, and `each_condition_alone_is_enough_for_a_signature`, which takes away each condition on its own in the store; all with 30 seeds), `aws/crates/engine/tests/machine.rs` (a disk that comes after the gate).

**Not built:**
1. Joining by proof of the instance. The design asks for the signed identity document of the instance (RSA SHA-256 over the document, checked with the regional AWS certificate), accepted once, only for an instance that this group made, and no token in its metadata. Today a machine of a group joins with a token like any other, and a person accepts it. It needs the labels `group` and `ec2-instance`, or the group does not know it as its own and every removal needs a signature. The template carries no user data yet: nothing starts the agent by itself.
2. Growing beyond what the account allows, and a machine that AWS takes back for good: the group makes no new one in its place.
3. A member of the core that is reached by an address which neither the agent nor AWS names for its machine, such as one behind a proxy, is not recognised.
4. Rows in `gone_machines` are never removed.
5. More than one subnet or instance type, and choosing the zone by the disks that wait there.

## 8. Prior art read

| Source | What we take | What we do differently |
|---|---|---|
| cloud-provider-aws `cbc2725e`: `pkg/providers/v1/aws_loadbalancer.go` (`ensureLoadBalancerv2`, `ensureTargetGroupTargets`, `obtainTargetGroupActualTargets`) | targets by address and port, so one group serves changed ports. Targets that drain still show up in readings | it takes targets out even if none is left. We keep the last ones. It names the balancer after a hash and finds it by name. We have owner tags and the ID |
| aws-load-balancer-controller `6915c742`: `pkg/service/model_build_target_group.go`, `pkg/targetgroupbinding/resource_manager.go` | `Port` of a target group is not in the data path. The group of the balancer is what the machines let in | client addresses are lost there by default for `ip` targets. Ours stay. It deletes all targets when the service is not found |
| external-dns `fa795355`: `provider/aws/aws.go` (`ApplyChanges`, `submitChanges`), `plan/plan.go` (`calculateChanges`) | alias records with the zone of the balancer, a TXT record that says whose a name is | it looks for the owner in the TXT record and changes with `UPSERT`. We know our records from our store, read before writing, and never follow the TXT record |
| cert-manager `815909b0`: `pkg/controller/acmechallenges/sync.go` (present, check, accept), `pkg/controller/certificates/trigger/trigger_controller.go` (`shouldBackoffReissuingOnFailure`) | the authority is told only after the record is in force, and tries get rarer | it asks the name servers itself. We rely on Route 53, whose change is `INSYNC` before the part counts as ready, and wait 30 s more. It deletes the record after each order. Ours stays |
| aws-ebs-csi-driver `88a60b2c`: `pkg/cloud/cloud.go` (`DetachDisk`), `pkg/cloud/devicemanager/allocator.go` | the detach is read back. Names for devices are not used again at once | it detaches on the word of Kubernetes, which after six minutes stops waiting for a node that does not answer. We need a proof, however long it takes |
| EC2 API reference `2016-11-15`: `StopInstances`, `AttachVolume`, `DetachVolume`, `ModifyVolume`, `CreateVolume`, `DescribeInstances` | states, limits, and that a mounted disk hangs in `busy` | |
| spiffe/spire `245f1ace`: `pkg/server/plugin/nodeattestor/awsiid/iid.go` | a machine proves itself with the signed identity document; it is accepted once; the instance is looked up with `DescribeInstances` | not built yet (section 6). SPIRE trusts any instance of the account. We would accept only one that a group made |
| kubernetes/autoscaler `e4a5f370`: `cluster-autoscaler/FAQ.md`, "How does scale-down work?" | one node that is not empty is drained and ended at a time; a node can be marked so that it is never removed; it is tainted so that nothing new comes | it ends empty nodes in bulk, up to 10, and decides on its own which nodes are unneeded. We remove only what a smaller number in a file asks for, one at a time, and keep a record of the drain that the gate reads |
| EC2 API reference: `CreateLaunchTemplate`, `LaunchTemplate`, `RunInstances`, `Instance` (`blockDeviceMapping`, `rootDeviceName`) | what a template holds, and how attached disks are listed | |
| our own S3 types of build 3 (`aws/crates/engine/src/depth.rs`) and the [S3 user guide on blocking public access](https://docs.aws.amazon.com/AmazonS3/latest/userguide/access-control-block-public-access.html) | what counts as a loss is decided there once, for files with `AWS::S3::Bucket` as well | |

## 9. In a real account

**Tried on 2026-12-21** in eu-central-1, with `aws/crates/trial/tests/real.rs` and by hand:

| Question | Answer |
|---|---|
| Does creating a record that exists fail, or does it overwrite? | It fails with `AlreadyExists`, also for a record that was made by hand and with other content. The old one stays |
| How is a name read back? | in small letters and without the dot at the end. The identifier keeps the letters of the request |
| Is the policy accepted right after the bucket? | yes. Bucket and policy were ready after 20 s, and stayed as described for 15 minutes |
| Does Cloud Control make the parts of an `Entry`? | the security group and both target groups with their targets, yes. **The balancer, no:** AWS answered that this account does not support load balancers, which only its support can change. The object says so in its status, and nothing else was harmed |

**Still open:**

| Question | Cost |
|---|---|
| `Entry`: the balancer and its listeners, and their timing. How do draining targets and the attribute lists look when read back? | balancer about 0.03 dollars an hour, 2 public IPv4 addresses 0.01, two spot machines 0.02 |
| `Entry`: does our proxy see the caller's address, and does a rule for the group of the balancer let callers in? | same run |
| `Entry`: does the security group go within the usual time after the balancer? Its network interfaces are said to linger | same run |
| `Domain`: is the TXT record at all servers when Cloud Control says `SUCCESS`? | nothing |
| Let's Encrypt staging: a whole order, and a renewal that is brought forward | nothing |
| Let's Encrypt itself, once, for one name | nothing |
| `Volume`: a disk of 1 GiB that is made, attached, moved by a drain and deleted. Which texts does Cloud Control give for "in use", "wrong zone" and "too many changes"? How long do attach and detach take? | gp3 about 0.095 dollars per GiB and month, so less than 0.01; two spot machines 0.02 an hour |
| `Volume`: a machine that falls silent is stopped after a signature, and the disk moves. **A spot machine can be stopped only if it was asked for as `persistent`** | same run |
| `Volume`: five changes of size in a day, to see the refusal | same run |
| `Volume`: how long is `terminated` still told? After that the disk waits for a person | same run |
