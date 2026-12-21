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

## 6. Not built: machine groups

Machines join one by one with a token.

**`Volume` on EBS** needs, in this order:
1. An order for the node beside `VolumeOrder`: find the attached device, make a file system only the first time, and say `Missing` when it is empty later. LVM is the only kind of disk that the node knows.
2. The place of a disk that can move. Today a `VolumeRow` names one node for good.
3. A call that stops an instance, and the reading `stopped` as proof, before the disk is taken from it (`design/base-resources/volume.md`, Fencing). The engine for AWS has no such operation. "Not found" is no proof.

They need:
1. Proof that a new machine is the one that we ordered. The design asks for the signed identity document of the instance, accepted once, and no token in its metadata. Joining knows only tokens and a person who compares keys.
2. The rule for removing machines, not built yet. `AWS::EC2::Instance` counts as holding data, so each delete waits for a signature today.
   **Decided by the owner on 2026-12-21:** a cloud machine may be deleted without a signature only if all four hold: a machine group created it, it has been drained, it holds no volume, and it is off the list of machines. Every other deletion of a machine still needs a signature.
   - The exception is in the gate, in one place, and is checked again right before the call to AWS, from state that was read again. Missing, empty or unreadable input for one of the four means that a signature is needed.
   - "Created by a machine group" comes from our own record of the creation and the owner tag together, never from the tag or the name alone.
   - "Holds no volume" covers local volumes, volumes in the trash, snapshots, and attached EBS disks, also those that kermanich does not know.
   - A smaller number in a file shrinks the group one machine at a time, with the brakes for lost and drained machines. The plan names the machines that would go. Deleting the group, or an empty or missing file, does not use the exception.
   - A machine that hosts a member of the core is never removed this way.
3. Parts: a launch template (it can ask for spot, `AWS::EC2::Instance` cannot) and one instance for each machine, so that we choose which one goes. An Auto Scaling group chooses by itself.

## 8. Prior art read

| Source | What we take | What we do differently |
|---|---|---|
| cloud-provider-aws `cbc2725e`: `pkg/providers/v1/aws_loadbalancer.go` (`ensureLoadBalancerv2`, `ensureTargetGroupTargets`, `obtainTargetGroupActualTargets`) | targets by address and port, so one group serves changed ports. Targets that drain still show up in readings | it takes targets out even if none is left. We keep the last ones. It names the balancer after a hash and finds it by name. We have owner tags and the ID |
| aws-load-balancer-controller `6915c742`: `pkg/service/model_build_target_group.go`, `pkg/targetgroupbinding/resource_manager.go` | `Port` of a target group is not in the data path. The group of the balancer is what the machines let in | client addresses are lost there by default for `ip` targets. Ours stay. It deletes all targets when the service is not found |
| external-dns `fa795355`: `provider/aws/aws.go` (`ApplyChanges`, `submitChanges`), `plan/plan.go` (`calculateChanges`) | alias records with the zone of the balancer, a TXT record that says whose a name is | it looks for the owner in the TXT record and changes with `UPSERT`. We know our records from our store, read before writing, and never follow the TXT record |
| cert-manager `815909b0`: `pkg/controller/acmechallenges/sync.go` (present, check, accept), `pkg/controller/certificates/trigger/trigger_controller.go` (`shouldBackoffReissuingOnFailure`) | the authority is told only after the record is in force, and tries get rarer | it asks the name servers itself. We rely on Route 53, whose change is `INSYNC` before the part counts as ready, and wait 30 s more. It deletes the record after each order. Ours stays |
| aws-ebs-csi-driver `88a60b2c`: `pkg/cloud/cloud.go` (`DetachDisk`), `pkg/cloud/devicemanager/allocator.go` | the detach is read back. Names for devices are not used again at once | it detaches on the word of Kubernetes, which after six minutes stops waiting for a node that does not answer. We need a proof, however long it takes |
| EC2 API reference `2016-11-15`: `StopInstances`, `AttachVolume`, `DetachVolume`, `ModifyVolume`, `CreateVolume`, `DescribeInstances` | states, limits, and that a mounted disk hangs in `busy` | |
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
