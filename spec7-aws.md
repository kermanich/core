# Base resources whose class is `aws`

`Entry` and others can leave their work to AWS. On 2026-12-21 the `Bucket` and the records of a `Domain` were tried in a real account (section 9). The `Entry` has run **against the simulated AWS only**, apart from its security group and target groups.

## 1. How a class works

The controller of the base resource describes ordinary `AWS::…` objects as its parts, as the Postgres engine makes a `Volume` and a `Service`. It calls nothing itself (`crates/control/src/builtin/aws`).

- Plan, drift, owner tags, budgets and the gate treat the parts like objects from a file. A part that holds data goes only with a signature.
- **Until somebody signs, a delete that waits changes nothing in the account** (`spec1.md`, "Deletes that wait"). The parts are not told of it either, so no record, listener or policy goes ahead of its parent. The disk goes on following its program and the balancer the machines. A machine of a group that vanishes from the account is found within a day, and a person is asked before there is a new one, just as without the delete. Test: `aws/crates/trial/tests/disk.rs`, `a_delete_that_waits_changes_nothing` and `what_an_older_version_took_away_comes_back`. Before 22 December 2026 the parts without a loss of their own went at once: the records and listeners were gone while the balancer waited for a signature.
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
    machines: [sg-…]                       # groups of the machines. They get a rule for this balancer
```

| Part | Why |
|---|---|
| `AWS::EC2::SecurityGroup/<name>-callers` | ports 80 and 443 for `callers`. A balancer that starts without a group can never get one |
| `AWS::ElasticLoadBalancingV2::LoadBalancer/<name>` | type `network`, passes connections on. Its name is what callers use, so deleting it needs a signature |
| one `AWS::EC2::SecurityGroupIngress` for each group in `machines` and each port | lets the balancer in, and nobody else |
| two `TargetGroup`, two `Listener` | TCP 80 and 443 to `httpPort` and `httpsPort` of the machines |

`status` has `address` (the DNS name), `zone` (for an alias record), `securityGroup`, `machines` that serve, `left` with the reason for each machine that does not, and `warning`.

**The address of the caller stays.** The target groups set `preserve_client_ip.enabled`, so our proxy sees the caller as the other end of the connection. The other way is proxy protocol v2. With that, the proxy believes whoever reaches its port, and has to know which connections bring the header. The price of our way: the machines have to be in the same VPC or a peered one in the region, and a machine cannot reach itself through the balancer.

**The machines have to let the balancer in.** With `machines` the entry makes the rules in those groups, and takes them away with itself. The groups stay whose they are. Without it, whoever owns them adds a rule for `status.securityGroup` on the ports of the proxy. That is enough, also with the caller's address kept.

**Which machines get callers.** All that are not drained, closed for programs, blocked or lost, at the private address that their agent reports. A change is seen at once through the store. An empty list is never written because something is not known:

- A machine that has not said its address keeps the one that was used before.
- If no machine at all is known to be well, the list stays as it was, with a `warning`. The balancer checks the machines itself.
- If the balancer has no listener for a port, or for none, `warning` says that it passes nothing on there: its address still answers in DNS, and the machines are well, so nothing else would show it.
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

**Machines.** A machine can have such disks when a person gave it two labels: `ec2-instance: i-…` and `zone: eu-central-1a`. The instance also needs the tag `kermanich:installation` with the name of the installation: without it the writer may not attach a disk to it (`MachinesOfOthers` in `aws/crates/access/src/template.rs`). Machines of a `NodeGroup` have the labels and the tag by themselves. Nothing else makes a machine one of EC2, because the label also says which instance may be stopped. Two machines with the same instance get no disk. A machine takes 20 disks, or the number in the label `ec2-disks`. The zone is chosen with the first machine and stays.

**Never on a machine that hosts the core.** The placement leaves such machines out, whatever labels they have (`able` in `volume.rs`; the same test of keys and addresses as for groups, section 6). If no other machine can have the disk and no `NodeGroup` is there, the plan says so in a note, and `kermanich why` says it as long as the disk waits. No disk is made meanwhile, so nothing is paid for. It goes on by itself when a machine comes. So an installation of only the three first machines has no volumes of the class `aws`.

Why the writer may not touch these machines (`FirstMachines` in `aws/crates/access/src/template.rs`, tag `kermanich:start`):

| If it could | What goes wrong |
|---|---|
| stop them | They hold the store, OpenBao and the broker that lends the writer. When two of three are off, nothing can be changed any more, and kermanich cannot start them again, because it runs on them. One mistake, or one stolen login, ends the installation |
| take disks off them | One of these disks is the store |
| attach disks to them | Whoever has a stolen writer chooses what is on the disk. A disk with the same names as that of the system can be taken for it at the next start (not tried), and then a stranger's program runs beside the keys of everything |
| mark them, or change their attributes | The mark makes a machine ours, so it opens all of the above |

A smaller right is possible: only `AttachVolume` and `DetachVolume`, only for disks with our mark. It leaves the third line open, and **it would bring nothing**: `start.yaml` puts each of the three machines into a zone of its own, and a disk of EBS never leaves its zone. So it could not move to another of them. It would only outlive its machine. On the way it would have to be taken from a silent machine, which needs that machine stopped (first line), or a person who does it.

What three machines have instead: a volume on the machine with a backup (`spec16-volume-backup.md`), or a `StatefulService` whose program keeps a copy on each machine. Whoever needs disks that move adds a `NodeGroup` with at least two machines in one subnet.

Not covered: a machine that was a member and is none any more still has the tag `kermanich:start`, and the core does not remember it: `forget_member_tokens` in `nodes.rs` deletes its rows, and the line in the audit log has only a name. If a person gives it the two labels, it is chosen and AWS refuses. The object then names the tag as the first thing to look at, and waits.

**On the machine.** The agent (feature `ebs`) finds the disk by the serial number of the NVMe device. It makes a file system only if the core says that the disk never had one, and only if the disk can be read and is blank. While it does so, the LUKS label is `new-<id>`, and `vol-<id>` when it is complete, so an attempt that was cut off is known. Anything else on a disk is left as it is and reported. A blank disk that had content is `Missing`, and a person is asked. The agent writes down that the disk was complete, so this also holds when the core never heard of it. One answer `create-empty` makes one file system: its ID goes along with every later order, and the agent takes each ID once (`node/spec1.md`, section 8). A machine that never had the disk cannot know what another one did: if the core never heard "ready", the disk moves, and it is blank there, it gets a file system without a question.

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
- A signature that was asked for stays asked for, also when its reason is gone. The driver looks for the open question before it uses the exception (`driver::ask_gate`). Until 2026-12-22 this was true only as long as nothing woke the object: a new core, for example, deleted the machine without the answer once all conditions held.
- **The file has the old number again** before the instance has gone: it stays, the question is dropped, and an answer that comes late does nothing. Only a machine that has left the list already, or whose delete has begun, still goes, because it cannot join a second time; after it comes a new one. The same holds when an order to delete the whole group is taken back. Until 2026-12-22 the group waited for the signature in all of these cases, and signing deleted a machine that was wanted. Tests: `a_machine_that_never_joined_needs_a_signature` and `a_machine_that_holds_a_disk_needs_a_signature` in `group.rs`.

Tests: `gate::tests::a_group_deletes_its_machine_only_when_all_hold` (each condition false or unknown on its own, and what is not waived), `aws/crates/trial/tests/group.rs` (shrinking without signatures, a restart in the middle, an unknown disk, a machine that never joined, a machine of the core and one where it cannot be told, another machine that is lost or that a person empties, deleting the group, and `each_condition_alone_is_enough_for_a_signature`, which takes away each condition on its own in the store; all with 30 seeds), `aws/crates/engine/tests/machine.rs` (a disk that comes after the gate).

**Machines that join by themselves.** With `spec.aws.role: web` the group makes three things before the first machine, and they go with the group:
- **The role `web`**, below `/kermanich/<installation>/` and with the boundary of the installation. Only EC2 may take it on, and it has no rights. It only says which machine speaks. The boundary comes with the stack of `kermanich cloud connect aws --write`, so without that stack AWS refuses the role.
- **The instance profile `web`** with that role.
- **The launch template**, which has the profile and, as user data, `kermanich setup --join kg1.…` with the addresses and public keys of the members. No secret is in it. cloud-init runs it once, at the first start; the agent asks from then on. The template waits until a member of the core is known, and an existing one stays as it is while none can be read. New members change it for new machines only.
- `HttpPutResponseHopLimit` is 1 for these groups: a copy, whose network is one step further, gets no answer from the metadata and cannot speak for its machine.

Without `role` there is no profile and no user data. Such a machine joins with a token like any other, and a person accepts it. It needs the labels `group` and `ec2-instance`, or the group does not know it as its own and every removal needs a signature.

If `role` is taken out of the file, or changed, the plan shows that the old role and profile go. Machines that are there keep what they have; they have joined already. `cloud connect --from` gives the writer the rights for roles and profiles when a file has a group with `role`.

**A machine keeps the version of the template that it was made with**, as a number in its own description. It must not be a link to the newest version: AWS counts one up with every change, and each change of the group, or a new member of the core, would then ask for a signature to replace every machine that is there. A simulator that did not count hid this until 2026-12-22. New machines wait until the template has settled, and the engine calls it settled only when AWS shows a new version number, or after 2 minutes.

EC2 does not know a new profile for some seconds and refuses the machine meanwhile. The engine says that it waits, and tries again.

Tests: `aws/crates/trial/tests/joining.rs` (the token comes from the user data of the template; the role and its end), `aws/crates/engine/tests/access.rs` (the writer may make this role, profile and machine, and no role elsewhere).

**Not built:**
1. An image with our programs that we publish. A person makes it (`spec.aws.image`) with `kermanich setup --image`, which goes the same way as `setup --join` (`core/crates/setup/src/plain.rs`) but starts nothing and makes no key. The guide is `docs/aws/image.md`. It also needs cloud-init, which runs the user data. Nothing checks an image before the first machine is made.
2. Growing beyond what the account allows, and a machine that AWS takes back for good: the group makes no new one in its place.
3. A member of the core that is reached by an address which neither the agent nor AWS names for its machine, such as one behind a proxy, is not recognised.
4. Rows in `gone_machines` are never removed.
5. More than one subnet or instance type, and choosing the zone by the disks that wait there.

## 7. The programs for AWS on a machine

`kermanich setup` and `kermanich upgrade` install both on every member, because any member may lead. They are off until an account is connected: systemd starts them only while `/etc/kermanich/accounts.yaml` is there (`ConditionPathExists`).

| | Broker | Engine |
|---|---|---|
| Unit and program | `kermanich-broker-aws` | `kermanich-engine-aws` |
| User | `kermanich-broker` | `kermanich-aws` |
| May write | `/run/kermanich` | `/run/kermanich/engines` |
| Socket, and who is answered | `broker.sock`: the core. Root may ask how the accounts are, and gets no login | `engines/aws.sock`: the core |
| Reads | `accounts.yaml` and `/etc/kermanich/aws/` (root writes, group `kermanich-broker` reads) | `aws.types` |
| Role of the machine (`169.254.169.254`) | yes | no |

- **The role of a machine is for the broker alone.** Whoever has it can take on the role that writes. Core, engines, console and OpenBao are refused by the kernel (`IPAddressDeny` in their units), containers by the rules of the node agent. Root and people with a login on the machine are not refused.
- **The types of AWS** come with the programs (`aws.types` beside them), so `explain`, `plan` and errors know them also without an account. `/etc/kermanich/types.yaml` names others instead, with their checksum, and then an upgrade does not change them.
- `budget.sock` belongs to the group `kermanich-engines`. The engine is not in the group `kermanich`, so it cannot give orders to the core.
- `kermanich doctor` looks at both, and has the broker ask AWS for the reading role of each account.
- A new member gets `accounts.yaml` and `/etc/kermanich/aws/` with its kit, and a backup has them.
- **Upgrade** from a release without them brings them. The way back takes them off again. Programs without them are refused while an account is connected.
- A folder that a person built may lack all three files. The rest works, and `doctor` says so.

Test: `core/e2e/aws/run.sh`.

### Connecting an account

`kermanich cloud connect aws --account … --region …`, on a member, as root:

1. It writes a CloudFormation file with the rights, and says in words what the file allows.
2. It writes `accounts.yaml` on every member, over SSH as `kermanich upgrade` does, and starts both programs.
3. A person with administrator rights in the account applies the file with their own login, on any machine. **That login never comes near kermanich.** Nothing has to be copied back from AWS, because all names follow from the account and the installation.
4. `kermanich doctor aws --account … --region …` asks AWS itself which rights are missing.

Each new file replaces the one before. So it also has the rights for all types that objects in this account have now, whatever `--from` names. The first file allows reading only. `--write` gives a new file with the second role. The same command without `--write` takes that back. `kermanich cloud disconnect aws` makes every member forget the account and names the commands that delete the stack.

**How a member proves who it is.** No way below but the last needs a secret that lives long.

| Way | For | Why, or why not |
|---|---|---|
| Role of the machine (`machine: true`) | members in AWS | Nothing to keep. The role may do nothing but take the two others |
| IAM Roles Anywhere (`certificate`) | members elsewhere | The broker makes a key in its memory, and the courier signs a certificate for an hour. Needs nothing that AWS has to reach |
| OIDC with our own issuer | not built | AWS would have to fetch our keys from a public web address with a public certificate. An installation in a cellar has none, and when that page is down nothing can be changed |
| A token of another issuer (`token`) | by hand | for whoever has one already |
| Access key (`key`) | by hand, the last choice | It counts until somebody deletes it |

**The certificate** has the name `spiffe://<installation>.internal/w/kermanich-broker-aws`. The authority is the one that names workloads, and AWS trusts it in this one name only. No workload can have it, because their names are IDs that the core gives. The courier gives it to the user `kermanich-broker` alone and writes that down. Whoever owns OpenBao or the machine of a member can get it, and so can take on both roles. The emergency brake is in the account: disable the trust anchor, or delete the stack. Logins that were lent count for up to an hour longer.

**The rights** are computed from the types in use: what kermanich makes by itself (network, machines, disks, balancers, S3, RDS, Route 53) and the types in the folders of `--from`. The schema of each type names its actions. The reader may read the roles of the account in every case: AWS leaves them out of its list of tagged things, and the search for everything with our mark needs them. Limits:

- Roles, instance profiles and policies: only below the path `/kermanich/<installation>/`. A role only with our boundary, which allows the services in use and never IAM.
- Never: users, `sts:AssumeRole`, stacks, organisations, Roles Anywhere, commands on machines through SSM, and any change of our own roles, policies and boundary.
- `PassRole` only for roles below that path, so nobody can start a machine with the role of the members.
- Machines and disks: only those with the tag `kermanich:installation`. The tag can be set only when they are made, unless `--take-over` is given while machines are taken over from Terraform.
- Linked roles only for five named services, KMS grants only for services of AWS, secrets only those that RDS makes.

**What a stolen writer can still do**: read, change and delete all buckets, databases, networks and names of the account that the types in use reach, also those that kermanich did not make. AWS has no condition for "ours" that all these services know. So give kermanich an account of its own. What it cannot do: get more rights, make a way back in that outlives the stack, or touch machines of others.

**State.** The simulator decides as IAM's documents say: `aws/crates/engine/tests/access.rs` applies the file, compares the rights with what the engine asks for, and tries the attacks. `core/e2e/aws/run.sh` walks the path of a person on virtual machines. **Not tried in a real account yet.**

### The first machines of an empty account

kermanich runs on machines, so something else has to make the first ones. `kermanich cloud start aws` writes a CloudFormation file (`core/crates/cli/src/aws/start.yaml`, the same for everybody) and the command for a person who has administrator rights. It runs anywhere, asks AWS nothing and needs no login.

**What the file makes:** a network over three zones, one or three members with bare Debian 13, a disk for the store on each, a role for them, and rules that let in nothing but SSH from the person's addresses. Nothing of kermanich is on the machines. From there on every step is the same as on machines of your own.

| Way | Why, or why not |
|---|---|
| **CloudFormation, written by us, applied by a person** | One command, needs no program but the client of AWS, shows its changes before, and deletes everything that it made. We never see the login |
| A script around the client of AWS | Stops in the middle and leaves parts behind. It would need its own list of what it made |
| kermanich on a laptop (`kermanich dev`) makes them | The installation on the laptop would own the members, needs a login with many rights, and has to hand them over to one that does not exist yet |
| Terraform | What we replace |

**CloudFormation stays the owner of these machines.** kermanich never deletes a member, and the writer has no right to give a machine the role of the members. So the fourth and fifth member, or another type of machine, come from a person too.

Details that cost data if they are wrong:
- The image is looked up by EC2 when it starts a machine (`resolve:ssm:` in the launch template), not by CloudFormation. If CloudFormation looked it up, applying the file again after the next Debian image would **replace every member at once**. For the same reason members always use version 1 of the template.
- Members cannot be ended by mistake (`DisableApiTermination`), except with `--trial`.
- Members are never spot machines, except with `--trial`: then AWS can stop them at any time.
- One member can become three with the same file. The first one stays.
- Everything has the tag `kermanich:start`, and not `kermanich:installation`. The writer may change machines with the second one, and never one with the first, also while machines are taken over from Terraform.
- Machines have public addresses, because a NAT gateway costs more than small members do. The rules decide what gets in.

**State.** `aws/crates/engine/tests/start.rs` checks each property against the schemas of AWS, and applies the file in the simulator: three zones, one that becomes three, nothing left at the end. **Not tried in a real account yet**, above all the lookup of the image.

### What it costs

**Before: `kermanich cloud price <folder>`.** For each object of a target with an account: what it costs a month now, and what it would cost with these files. It makes nothing and changes nothing. The engine asks AWS's own price list with the role that reads.

- A price is given only if exactly one line of the list fits, for the unit that we expect. Otherwise the word is `unknown`, and the sum says `at least`. **Unknown is never shown as 0.**
- Things that cost only what is used (`by use`), such as buckets and queues, are named without a sum: nobody knows the use before.
- It is the public price for 730 hours, without taxes, discounts, free amounts and traffic. Spot machines are counted with the full price, and the line says so.
- Known are machines, disks, NAT gateways, addresses, load balancers, databases of RDS (PostgreSQL, MySQL, MariaDB), ElastiCache, keys, secrets and zones. For other types the answer is `unknown`.

**After: `kermanich cloud costs`.** What each connected account has cost on the last full days, by day and by service, from Cost Explorer. It is the whole account, also what kermanich did not make: one more reason for an account of its own.

- AWS takes 0.01 dollars for each question, so nothing asks by itself, neither the console nor an alert.
- Credits are not taken off. Otherwise a gift from AWS would hide what is running.
- AWS needs up to a day, and marks days that can still change.
- The owner of the account has to allow roles to see bills once, signed in as root. The error says so.

### Taking over from Terraform

`kermanich import aws` writes files for what it finds. `--terraform <file>` limits that to what one root module of Terraform or OpenTofu has made, and prepares the change of hands:

```
terraform show -json | kermanich import aws --account … --region … --to targets/shop --terraform -
```

- **The state holds secrets, so it is read on the person's computer.** Only types and identifiers go to the core. An error never repeats a piece of it.
- `cli/src/aws/terraform.yaml` says for about 90 types of Terraform which of our types they are, and which attributes make the identifier. **A type is in the table only if everything that can write to the same object is there too.** `aws_s3_bucket_versioning`, for example, is no object for us, but a part of the bucket: it leaves Terraform together with the bucket, or both stay.
- What is not in the table, lives in another account or region, cannot be read, or would not give an empty plan stays in Terraform. Each one is named with the reason.

**The steps, each with its way back**

| Step | What proves that it is right | Back |
|---|---|---|
| 1. Import and apply the files (`manage: false`) | the import itself: a plan of the files changes nothing, or the object is named as a fault of ours | delete the folder's target with `retire: true`. It only forgets, after a signature if there are many |
| 2. Look for some days | `kermanich status aws` shows no difference that nobody made | the same |
| 3. `<name>-leave-terraform.sh`: saves the state, runs `terraform state rm`, and ends with a plan | that plan says that nothing changes | the saved state, or step 5 |
| 4. `manage: true` | the plan names only the account. Then our tags are written, and nothing else | step 5 |
| 5. Back to Terraform: `manage: false`, the old blocks, and `<name>-back-to-terraform.tf` with an `import` block for each resource | Terraform's plan imports and changes nothing. `ignore_tags` with our prefix, or it wants to remove our tags | |

Between 3 and 4 nobody changes the objects. Between them is also the only moment in which both could, if 4 comes before 3. kermanich cannot see that, so the text says it.

**State.** `aws/crates/trial/tests/terraform.rs` goes through 1, 2, 4 and 5 in a simulated account: only tags change, and after the way back everything is as it was. The state in it is written by hand in the documented form. **Neither Terraform itself nor a real account was part of a test yet.**

### Leaving an account

1. `retire: true` in target.yaml, and apply. What holds data asks for a signature, and so do many objects at once. Databases leave a last snapshot.
2. `kermanich cloud left aws --account … --region …` asks AWS what carries our mark **now**. It ends with 2 while something is there, and with 1 if it could not look. The roles and the trust of the stack with the rights do not count: the stack goes last. The daily search does the same, but up to a day late. When nothing is left, it prints the next steps.
3. `kermanich cloud disconnect aws …`, then a person deletes the stack with the rights.
4. The first machines go last, with their own stack.

`left` sees what has tags, and roles. It does not see last snapshots, and prints the command that shows them.

**State.** `aws/crates/trial/tests/cost.rs` checks prices against numbers worked out by hand, with lines copied from AWS's real price list for one region, and `left` with things of others beside ours. **Not tried in a real account yet.**

## 8. Prior art read

| Source | What we take | What we do differently |
|---|---|---|
| cloud-provider-aws `cbc2725e`: `pkg/providers/v1/aws_loadbalancer.go` (`ensureLoadBalancerv2`, `ensureTargetGroupTargets`, `obtainTargetGroupActualTargets`) | targets by address and port, so one group serves changed ports. Targets that drain still show up in readings | it takes targets out even if none is left. We keep the last ones. It names the balancer after a hash and finds it by name. We have owner tags and the ID |
| aws-load-balancer-controller `6915c742`: `pkg/service/model_build_target_group.go`, `pkg/targetgroupbinding/resource_manager.go` | `Port` of a target group is not in the data path. The group of the balancer is what the machines let in | client addresses are lost there by default for `ip` targets. Ours stay. It deletes all targets when the service is not found |
| external-dns `fa795355`: `provider/aws/aws.go` (`ApplyChanges`, `submitChanges`), `plan/plan.go` (`calculateChanges`) | alias records with the zone of the balancer, a TXT record that says whose a name is | it looks for the owner in the TXT record and changes with `UPSERT`. We know our records from our store, read before writing, and never follow the TXT record |
| cert-manager `815909b0`: `pkg/controller/acmechallenges/sync.go` (present, check, accept), `pkg/controller/certificates/trigger/trigger_controller.go` (`shouldBackoffReissuingOnFailure`) | the authority is told only after the record is in force, and tries get rarer | it asks the name servers itself. We rely on Route 53, whose change is `INSYNC` before the part counts as ready, and wait 30 s more. It deletes the record after each order. Ours stays |
| aws-ebs-csi-driver `88a60b2c`: `pkg/cloud/cloud.go` (`DetachDisk`), `pkg/cloud/devicemanager/allocator.go` | the detach is read back. Names for devices are not used again at once | it detaches on the word of Kubernetes, which after six minutes stops waiting for a node that does not answer. We need a proof, however long it takes |
| Kubernetes `66452049` (v1.35.0): `staging/src/k8s.io/mount-utils/mount_linux.go` (`formatAndMountSensitive`) | a disk that cannot be read is an error, and not a blank one | it formats every disk without a known format at every mount, also one that had content. We ask, and the answer counts once |
| EC2 API reference `2016-11-15`: `StopInstances`, `AttachVolume`, `DetachVolume`, `ModifyVolume`, `CreateVolume`, `DescribeInstances` | states, limits, and that a mounted disk hangs in `busy` | |
| spiffe/spire `245f1ace`: `pkg/server/plugin/nodeattestor/awsiid/iid.go` | a machine proves itself with the signed identity document; it is accepted once; the instance is looked up with `DescribeInstances` | not built yet (section 6). SPIRE trusts any instance of the account. We would accept only one that a group made |
| kubernetes/autoscaler `e4a5f370`: `cluster-autoscaler/FAQ.md`, "How does scale-down work?" | one node that is not empty is drained and ended at a time; a node can be marked so that it is never removed; it is tainted so that nothing new comes | it ends empty nodes in bulk, up to 10, and decides on its own which nodes are unneeded. We remove only what a smaller number in a file asks for, one at a time, and keep a record of the drain that the gate reads |
| EC2 API reference: `CreateLaunchTemplate`, `LaunchTemplate`, `RunInstances`, `Instance` (`blockDeviceMapping`, `rootDeviceName`) | what a template holds, and how attached disks are listed | |
| kubernetes-sigs/cluster-api-provider-aws `a0a1c21f0329`: `cmd/clusterawsadm/cloudformation/bootstrap/` | the roles are a CloudFormation stack that an administrator applies; linked roles only for named services | its controllers may change every machine and pass every role that begins with its name. Ours are held by tag, path and boundary |
| aws/karpenter-provider-aws, Apache-2.0: `pkg/providers/instanceprofile/instanceprofile.go` `0c95a36a8ccd`, `pkg/apis/v1/ec2nodeclass.go` `cc5cda1f15f5` | makes the instance profile itself, below a path of the cluster; the role comes from a person. Tokens required, hop limit 1 | we make the role too, because it has no rights. The same limit |
| hashicorp/terraform-provider-aws, MPL-2.0, only read: `internal/service/ec2/ec2_instance.go` `b65a163d64ed` | tries again while EC2 says `Invalid IAM Instance Profile` or `has no associated IAM Roles` | the same two messages; we wait at most 5 minutes before it is shown as refused, and still try again after that |
| aws/karpenter-provider-aws `f54d9542f09c`: `website/content/en/preview/getting-started/getting-started-with-karpenter/cloudformation.yaml` | changes only to what carries the tag of the cluster; the tag only at the create | the same for machines and disks. It needs no other types, so its list is written by hand; ours is computed |
| kubernetes/kops `acf03d0bc1c6`: `pkg/model/iam/iam_builder.go`; eksctl-io/eksctl `add4629cfa4d` | rights from the features in use; both run with the login of a person who may do everything | we never ask for that login |
| aws/rolesanywhere-credential-helper `de6e086c9c08`: `aws_signing_helper/signer.go`; Roles Anywhere user guide ("trust model", "signing process", "CreateSession") | how a request is signed with a certificate; the trust policy has to name the anchor and the subject, otherwise every certificate of the authority counts | the key stays in the memory of one process, and the name follows from the installation |
| IAM user guide, "Permissions boundaries for IAM entities"; Service Authorization Reference for IAM and EC2 | who may make roles must be made to set a boundary, and must not be able to change it; which actions know which condition | |
| systemd 257: `systemd.unit(5)` (`ConditionPathExists`), `systemd.resource-control(5)` (`IPAddressDeny`) | a unit whose condition is not met is left out without an error. The address list is a BPF filter on the control group | |
| EKS best practices guide (`aws/aws-eks-best-practices`, `latest/bpg/security/iam.adoc`, blob `a9f76d73`), "Restrict access to the instance profile assigned to the worker node" | containers must not reach the role of the machine | there it is a hop limit of 1 or a rule that each cluster adds. Here it is always on, and it covers our own programs too |
| our own S3 types of build 3 (`aws/crates/engine/src/depth.rs`) and the [S3 user guide on blocking public access](https://docs.aws.amazon.com/AmazonS3/latest/userguide/access-control-block-public-access.html) | what counts as a loss is decided there once, for files with `AWS::S3::Bucket` as well | |
| hashicorp/terraform-provider-aws `e7236ebcc662`, only the guides: `website/docs/r/*.markdown`, section "Import", and `ignore_tags` in `index.html.markdown` | which text `terraform import` wants for each type. Names of attributes | facts in a table of our own. No code of the provider |
| opentofu/opentofu `923192f45336`: `website/docs/internals/json-format.mdx`, `cli/commands/state/rm.mdx`, `language/import/index.mdx` | the form of `show -json`, that a newer major version has to be refused, that a plan after `state rm` wants to create what still has a block | we also refuse a plan and a raw state file, with the command that is right |
| AWS's public price list (`pricing.us-east-1.amazonaws.com/offers/v1.0/aws`, read 2026-12-22); boto/botocore `a0995f49faf7`: `botocore/data/pricing/2017-10-15`, `ce/2017-10-25` | names of the fields, units, that one usage has several lines (`UnusedBox`, `Reservation`, regional NAT gateways) | not one price for a name: we say `unknown` when not exactly one line fits |
| EC2 user guide, "Create an Amazon EC2 launch template" (parameters of Systems Manager); Debian wiki `Cloud/AmazonEC2Image/Trixie` | `resolve:ssm:` with a public parameter is looked up at each launch; the names of Debian's parameters | the template is never changed for members |
| siderolabs/docs `4ce61fe9be19`, `public/talos/v1.13/platform-specific-installations/cloud-platforms/aws.mdx` | About 25 commands of the client of AWS by hand, and links to Terraform. The API of the machines is open to the internet | One file, and only SSH from given addresses |
| kops `acf03d0bc1c6`, `docs/getting_started/aws.md` | A user with full rights on EC2, IAM, S3 and more, and a key that lives until somebody deletes it. The program on a laptop makes the members | No key. The person's login makes them once |

## 9. In a real account

**Tried on 2026-12-21** in eu-central-1, with `aws/crates/trial/tests/real.rs` and by hand:

| Question | Answer |
|---|---|
| Does creating a record that exists fail, or does it overwrite? | It fails with `AlreadyExists`, also for a record that was made by hand and with other content. The old one stays |
| How is a name read back? | in small letters and without the dot at the end. The identifier keeps the letters of the request |
| Is the policy accepted right after the bucket? | yes. Bucket and policy were ready after 20 s, and stayed as described for 15 minutes |
| Does Cloud Control make the parts of an `Entry`? | the security group and both target groups with their targets, yes. **The balancer, no:** AWS answered that this account does not support load balancers, which only its support can change. The object says so in its status, and nothing else was harmed |

**Scripts for the rest:** `core/e2e/aws/real/run.sh`, in stages, the cheapest first. Its README says what each one proves and costs. **None of them has run yet.** They also answer what came up while this was built:

| Question | Stage |
|---|---|
| Does a launch template in CloudFormation look up `resolve:ssm:` for Debian's image? | `files`, `machine` |
| Does IAM's own simulator count a refusal for `instance/*` when it is asked without a resource? If so, `doctor aws` names rights as missing that are there | `machine`, `objects` |
| Which rights does Cloud Control ask for, type by type, when the writer makes, changes and deletes? | `objects` |
| Does the price list have exactly one line for what we ask, in every region? | `objects` |
| Does the stack with the rights go when no role with the boundary is left? | the end of each |
| Does CreateSession accept our certificate (ECDSA P-256, a URI as its name, one hour) and the aliases? | `OUTSIDE` |
| Does Terraform import everything back without a change? | `terraform` |
| Is the session of a machine's role named after its instance, does STS take the header that we sign, and how late does `DescribeInstances` show a new machine? | `group` |
| How long does EC2 refuse a new instance profile, and with which text through Cloud Control? | `group` |

`clean.sh` beside it takes away a run that was cut off, with nothing but the login. It asks AWS at the end what is there, and an error is never taken for "nothing". It ran against a stand-in for `aws` only.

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
