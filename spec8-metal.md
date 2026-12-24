# Own machines: power as a proof, and an address that moves

What bare metal needs from the core and has no cloud to ask for. Sections 1 to 8 are about the power, section 9 is about the address. Both are built, and wait for their first run on the test host.

## 1. What it solves

A machine is lost. Nobody knows whether its programs still run, so a numbered copy starts nowhere else: two of them at once could spoil data. Until now a person had to look and sign `confirm-dead`. A server has a management controller (BMC) that can take its power and say so afterwards. That is a proof, and the core can get it by itself.

## 2. Saying how a machine is switched

```
kermanich node power set m2 --address https://10.0.0.21 --system /redfish/v1/Systems/1 \
    --secret Secret/bmc-m2 --namespace /machines --certificate <sha-256> --fence automatic
kermanich node power list | check m2 | forget m2 | on m2 --why "memory replaced"
```

It is a setting of the installation, like the sign-in provider, and not a file in a repository: there is no `NodeGroup` yet, and it decides about machines, not about programs. Only an `Owner` may set it, and not over single sign-on, because it sends a login to an address. When `NodeGroup` comes, `powerControl` there becomes the way to write these rows.

- **Login:** a `Secret` with `import` and the keys `username` and `password`. The core has only its name and asks the courier for each call. It is in no log, message, history or row, and a failure is told without the address.
- **TLS always.** Either an authority that the system trusts, or `--certificate` with the SHA-256 of the one that the controller shows. With a pin, its name and time are ignored and its key is still proven. For an unknown certificate the command fails, sends nothing, and prints the SHA-256 it saw, for a person to compare with the controller's own screen.
- **The controller has to belong to the machine.** The agent reports the UUID from its firmware, and the core compares it with the `UUID` of the system. Some firmware turns the first three parts around, and that counts as the same. If the two differ, or the controller says `Off` while the machine talks to us, or it belongs to another machine already, it is never used. If one side has no usable UUID, `--fence automatic` does not act, and a person is asked, with the reason.
- The core reads every controller once an hour. One that fails for an hour gives an alert, so a broken one is found before it is needed.

## 3. When the power is taken

All of these have to hold, and they are looked at again just before the order:

| Condition | Why |
|---|---|
| the machine is `lost`: 30 s without a word, and no neighbour sees it. A neighbour is asked once more | a machine that others reach still works |
| a numbered copy without a disk there waits for the proof | the power hits every copy on it. A local disk cannot follow, so nothing would be won. For a cloud disk only the cloud's own word counts |
| not more than a third of all machines is silent. Those switched off count as silent | then the fault is probably ours |
| this core has led for a minute | after a change of leader all clocks start again |
| one machine at a time, and without a signature one in ten minutes | an error of ours must stay small |
| the machine is no member of the core, and not the one the leader runs on | losing a member can stop the core. A member needs a signature; its own machine the leader never takes |
| `--fence automatic`, or a signature that is less than an hour old | as `stop-machine` on AWS |
| `automatic` does nothing for 15 minutes after an update of the system has told the machine to start again. A person is asked meanwhile, and may sign at once | a machine that starts slowly is not lost. After that time the row above holds again |

## 4. What counts as a proof

1. The state is read first. If it is `Off` already, nothing is ordered.
2. The order is written down and is in the history, with who and why. Then `ForceOff` is sent, if the machine is still silent. After an error or no answer it is read again, and ordered again after 1 minute, after 2, then every 5.
3. **Two readings of `Off`, 5 s apart, both after the last word of the machine.** An accepted order, an error, no answer, `404`, `PoweringOff` or an unknown word are no proof.
4. The boot ID has to be the one that was seen last.

Then the same happens as after `confirm-dead`, and the machine is `off`. Its disks still count: nobody is asked to put an empty one in their place, and `replace` does not take it, until a person also runs `confirm-dead`. A disk in a machine without power is not lost.

## 5. Coming back

- The core never switches a machine on by itself. `kermanich node power on` needs a reason and works only when the controller says `Off`.
- **Back in the same boot: the machine was never off, and the controller lied.** It is `barred`: it gets nothing, and an urgent alert says that a copy may have run twice. This also holds after a wrong `confirm-dead`. Until now such a machine became `ready` again.
- **Back in a new boot:** as good as new.
- **Its old copies do not start again by themselves.** The agent starts what it has on disk without the core, so a machine that was switched on ran its old numbered copy for a few seconds beside the new one. The simulator found this. Now a numbered copy, and a job that had not begun, waits after a restart of the machine until the core says `Keep`, sends a newer assignment, or stops it. Without any answer it starts after two minutes, as `node.md` and `stateful-service.md` say: what a machine was told to run, it runs also without the core. It does not ask the neighbours yet.

## 6. What it cannot do

- **A controller that says `Off` twice and lies is believed.** Nobody else can say it. The machine is barred when it comes back, and by then the copy has run twice.
- **Switched on again by a hand or by the controller, without the core in reach,** a machine starts its old copies after two minutes, also numbered ones that went on elsewhere.
- Between the last look and the order there are some milliseconds in which the machine may come back. It loses its power then.
- Not built: IPMI (its passwords can be read from the wire), sessions of Redfish (each call has the login), `@Redfish.ActionInfo`, controllers that only know TLS with RSA key exchange or SHA-1, switched power sockets, and machines without a controller. For those `confirm-dead` stays.
- A job that must never run twice at once also waits for the proof, and gets it when a power-off happens. Alone it does not cause one.
- Outgoing calls now also accept TLS 1.2, because many controllers have nothing newer. That holds for web hooks, certificates and backups too. Only suites with ECDHE and an AEAD cipher are offered, which a test reads from the first message of the connection. Between our own programs it stays TLS 1.3 only.

## 7. Prior art read

| Source | What it does | What we do differently, and why |
|---|---|---|
| DMTF Redfish, `ComputerSystem.v1_29_0.json` and `Resource.json` (release 2026.2) | `ForceOff` "will transition", and afterwards `PowerState` is `Off`. A `UUID` in the byte order that `dmidecode` shows | an accepted order is no proof, so the state is read. Both byte orders are taken |
| [metal3-io/baremetal-operator](https://github.com/metal3-io/baremetal-operator), Apache-2.0, `pkg/provisioner/ironic/ironic.go` `97b0611`, `pkg/hardwareutils/bmc/access.go` `d0d3ab9`, `bmc/redfish.go` `124b89e`, `docs/api.md` `62ecd82` | `powerControl` for each host with a login from a Secret. A soft power-off, then a hard one. Does not order again while one is under way | no soft one: a lost machine cannot be asked. Its only choice for an unknown certificate is to check nothing (`disableCertificateVerification`); we pin it, because the login goes there |
| [medik8s/fence-agents-remediation](https://github.com/medik8s/fence-agents-remediation), Apache-2.0, `internal/controller/fenceagentsremediation_controller.go` `f8b370a`, `README.md` `2f6916c` | bars the node first, runs a fence agent, then frees the pods. The success of the agent is the proof | we read the state twice ourselves. We ask whether anything waits at all, and have a brake across machines |
| Kubernetes [KEP-2268](https://github.com/kubernetes/enhancements), Apache-2.0, `keps/sig-storage/2268-non-graceful-shutdown/README.md` `94314b9`; `pkg/controller/volume/attachdetach/reconciler/reconciler.go` `f2a52b6` | a person sets the taint `out-of-service` once the node is off, and has to take it away by hand. Without it, a volume is detached by force after a time | time alone never moves anything here. The mark belongs to one boot, so a new boot ends it and nobody can forget it |
| Pacemaker's fence-agents, GPL | only known by name, not read | |

No code was taken from any of them.

## 8. Tests

- **In the simulator** (`crates/control/src/tests/power.rs`): controllers that work, answer late, never answer, take orders and do nothing, fail in between, say `Off` and then `On`, answer for another machine, and lie. Whatever they do, no number runs twice, except behind the liar. Also a core that dies between any two steps, the brake, members, and wrong settings.
- **Certificate** (`crates/github/src/http.rs`): over TLS 1.2 and 1.3 the login never reaches a server with another certificate.
- **On real virtual machines:** `e2e/metal/fence.sh`, with a small Redfish server of our own (`e2e/metal/redfish`) in front of the switch of the host. See `e2e/metal/README.md`.

## 9. An address that moves

**Goal:** callers use one address, such as `10.0.0.80`. It is on one machine at a time, and when that machine fails, another one has it within about 4 s, also while no core is there. For one flat network, without a router that speaks BGP.

```yaml
kind: Entry
name: public
spec:
  addresses: [10.0.0.80, 10.0.0.81, "2001:db8::80"]
  nodes: {labels: {edge: "yes"}}     # default: all machines
  announce: {l2: {}}                 # or {l2: {firstNumber: 200, preempt: false}}
```

This is VRRP version 3 (RFC 9568), as `design/base-resources/route.md` section 6 says, written in Rust in the node agent: `vrrp.rs` decides, as pure functions, and `moving.rs` does it to the kernel and the network.

**Two machines may have an address for a moment.** Every edge serves the same routes and shares no state with the others, so this costs broken connections and no data. That is why no core has to decide.

### Who has it

| Rule | Why |
|---|---|
| The core sends one list to all nodes: addresses, machines with their own addresses, who is out. The agent keeps it on disk | a restart without a core works |
| An empty list counts only if it says that it is meant. An unreadable one: the agent takes nothing until a core sends it again | a gap in what we know removes nothing |
| Each machine works out the same order from the list. In each place of the order the addresses are shared out evenly, and ties go by hash | with two addresses two machines work, and after a loss its addresses do not all go to one |
| The holder speaks once a second. The next one takes over after 3 s of silence and a part of a second by its place | the default of the RFC |
| An edge whose proxy does not serve, that is drained, has no cable, or whose agent ends, takes the address off and says so (priority 0). The next one has it after about a third of a second | nobody waits for silence that is planned |
| Who is not first in the order waits 4 s longer for an address from which nobody was heard yet | machines that start together would otherwise all leave it to the quickest one. Found by the test with real kernels |
| It stays where it is when a better one comes back, unless `preempt: true` | each move breaks connections |
| The kernel gets the address for 3 s, again with each message | an agent that hangs cannot keep it |
| A holder whose messages the kernel refuses (its own firewall, for example) stays until it hears another one, and then gives way to anybody | the others take the address after 3 s. To give up before that leaves callers without anybody for 2 s, and for ever if there is no other machine. Found on real machines |
| An agent that could not speak for 3 s takes itself for replaced and listens first | found by the simulator: otherwise it wakes up and takes the address back |
| If no other machine could take the address, it stays for 60 s when the agent ends | one edge alone loses nothing by an update of its agent |

A machine that only does not answer the core stays in the list. The others hear whether it serves.

### On the machine

- The address goes to the card that has a network it belongs to, alone (`/32`, `/128`) and never as the sender of the machine's own connections.
- **Before the first use** after a start the agent asks three times whether somebody else has the address (RFC 5227, and neighbour solicitation for IPv6), 5 to 7 s in all. If so, it does not take it, and `status`, `why` and an alert name the hardware address. The core's list has the hardware addresses of all our machines, so none of them is called a stranger, also when two have the address. It asks again every 30 s. A machine of ours that is heard with the address ends the questions. After a move nobody asks, because it would cost seconds. Whoever uses the address later is reported when they speak.
- **Callers are told** at once, every 1.1 s for 5 s, then once a minute: ARP as question and as answer, for IPv6 a neighbour advertisement with `override`. Also when two holders have just heard each other.
- `arp_ignore=1` and `arp_announce=2` on that card: the machine answers only for addresses of the card that was asked.
- One thread does only this. It gives up when the rest of the agent has not looked at the proxy for 3 s.
- `Entry.status.addresses` says which machine has each address. The built-in alert `address` tells after a minute that an address is nowhere, on two machines, used by a stranger, or on a machine that cannot tell the others.

### What somebody in the same network can do

**VRRP has no authentication.** The RFC removed it, because it did not help (section 9 there). Somebody with a machine in the same network segment can:
- send messages in the name of one of our machines with a high priority. Then every edge steps back, and the address is nowhere;
- take the address by ARP or neighbour discovery, without any VRRP. That works against every address in such a network.

They cannot read or change what goes over TLS, because they have no certificate, but they can keep callers out. What we do: messages with a TTL or hop limit other than 255 are dropped, so nobody can send them through a router. So are those whose sender is no machine in the list, with a priority of 255, or damaged. The firewall of a closed machine lets protocol 112 in only from those machines, only to the two groups, only with 255. A forged sender passes all of this. **Put edges into a network of their own**, or let the switch check senders (DHCP snooping with ARP inspection, or filters for VRRP on ports that are no edges).

### Different from the RFC

| RFC 9568 | Here | Why |
|---|---|---|
| a virtual hardware address for each address (7.3) | the machine's own one, told anew after a move | many switches and hypervisors refuse a second one on a port. The price: a caller that ignores these messages stays with the old one until its own entry ends |
| preemption is on by default | off | it breaks connections |
| no word about a holder that slept | after 3 s it listens first | see above |
| anybody's priority 0 counts | only that of the known holder | late words of the one before would start a second election |
| a router is known by its number | by the address in the message; the number is still sent | a number can be the same twice while the list changes |

### Limits

- One machine carries everything for an address. More needs more addresses, or BGP (below).
- After a start of everything the addresses can be shared out unevenly, if the machines or their proxies need different times, and nothing moves back. `preempt: true` evens it out, and so does a drain.
- **The numbers** (`firstNumber` and following, 200 by default) must not be used by another VRRP router in the network, or both may step back. We do not look for that.
- If the machines cannot hear each other, for example because their own firewall drops protocol 112, each takes the addresses. The alert says so. A closed machine opens the way by itself.
- It does not work in clouds, over most Wi-Fi, and behind switches that tie addresses to ports.
- A machine that gets another address of its own says so to the core within 30 s. Until then the others do not hear it.
- Without a `Route` no proxy runs, and then no machine takes the addresses.
- `nodes` chooses by labels, as in `NodeService`. `route.md` writes `groups`.

### Considered and not taken

| | Why not |
|---|---|
| The core gives each address out with a lease, and a named deputy confirms it while the core is away, so that there are never two holders | the address could not move without a core, and it would be gone if the core and the deputy were away together. It prevents something that does no harm here |

### Prior art read

| Source | What it does | What we do differently, and why |
|---|---|---|
| RFC 9568 (VRRPv3), 5227 (address conflicts in IPv4), 4861 (neighbour discovery) | message, states, times, questions before the first use | see the table above. RFC 5227 forbids asking again and again, so we only listen while we have the address |
| [metallb/metallb](https://github.com/metallb/metallb), Apache-2.0, `internal/layer2/announcer.go` and `speaker/layer2_controller.go` `3db6aab`, `internal/layer2/arp.go` and `ndp.go` `c99a214` | every speaker works out the same winner by hash from the members it sees. Answers ARP itself. Announces at once and every 1.1 s for 5 s, as question and answer | same way and rhythm of announcing. We choose by who speaks, not by a list of members, and the kernel answers ARP. There the best one wins again when it comes back |
| [kube-vip/kube-vip](https://github.com/kube-vip/kube-vip), Apache-2.0, `pkg/arp/arp.go` `be536ea`, `pkg/vip/arp.go` `172d53f`, `pkg/vip/address.go` `fd5d59c` | a Kubernetes lease chooses. The address is on the interface, with a life of 60 s if it comes from DNS | the life in the kernel is 3 s and is for every address |
| [acassen/keepalived](https://github.com/acassen/keepalived), GPL-2.0: only the manual, `doc/man/man5/keepalived.conf.5.in` `2222f5b` | VRRP. Announces again every minute if told so. `nopreempt` keeps the address where it is | no source read or taken. We keep the repeat and the staying |

### How it is tested

- `vrrp.rs`: machines with clocks up to 15 % too fast or slow, and a network that loses, delays, repeats and cuts. After any mix of failures and then calm, one machine has the address within 12 s and keeps it. A loss costs less than 3.7 s, and giving up less than 0.5 s.
- `moving.rs`, with real kernels in network namespaces (needs root): three machines, a caller and a stranger, IPv4 and IPv6. The proxy fails, the cable is pulled, somebody forges messages, the agent ends, the last machine's agent is replaced.
- `closed.rs`: the kernel takes the rules, and the one for VRRP stands before those that let answers in.
- `e2e/metal/address.sh`, on virtual machines: a caller ten times a second, and the longest silence for a power cut, a hanging agent, a new agent, a dead proxy, a drain, machines that do not hear each other, and all of it without a core.

**Measured** on 2026-12-22 with `address.sh`, on five virtual machines (KVM) on one host, the longest silence for a caller: power cut 3.4 s, power cut without a core 2.9 s, hanging agent 0.1 s, new agent 0.4 s, dead proxy 0.7 s, drain 0.4 s. In the same run a machine whose VRRP was blocked cost 2.0 s; the cause is repaired (first table), and not measured again there yet.

### With routers: BGP

**Goal:** all edges work at the same time, and a lost one costs about a second. For networks whose routers speak BGP.

```yaml
kind: Entry
spec:
  addresses: [203.0.113.10]
  announce:
    bgp:
      asn: 64512
      peers: [{address: 10.0.0.254, asn: 64601}]
```

Every machine that `nodes` permits has every address, and announces it to those of the routers that are in one of its networks. The routers spread the callers. On the router each machine has to be a neighbour, with BFD and several paths switched on there. `kermanich` configures no router.

| Rule | Why |
|---|---|
| Either `l2` or `bgp`. An address needs a router with an address of its own kind. A router cannot be one of the machines | the plan says so, not the callers |
| An agent that does not know BGP gets an empty list that says that this is meant, and is not in the list of the others | it would settle the address with VRRP |
| The address is on `lo`, for 3 s at a time, and goes there before the route goes out | nobody is sent to a machine that does not take it |
| `arp_ignore=1` and `arp_announce=2` on the card towards the router | the machines must not answer for the address in their network |
| A route goes out only while the proxy serves, the machine is not drained and the agent has looked within 3 s. The end goes the other way round: first the route, then the address, by itself | what is on its way still arrives |
| If a route cannot be taken back, GoBGP is ended | the router takes the end of the connection for the end of the route |
| **A guard** (`kermanich-node guard`, a small process of its own) stands between the agent and GoBGP. It ends GoBGP when the agent ends or says nothing for 3 s. If the guard is killed, the kernel kills GoBGP | an agent that hangs cannot take anything back |
| Another router or BFD setting: GoBGP reads its file again, and unchanged sessions stay. Another number of our own: it starts again | a change costs only what it touches |
| It takes no route from a router, listens on no TCP port, and runs as a user of its own (61179) that may do nothing. When memory runs out it goes first | a router can send the whole internet |
| Hold time 9 s, a message every 3 s, BFD 3 × 300 ms | without BFD a loss is noticed after 9 s, and `why` says so |

A closed machine lets BFD (UDP 3784) in from the routers of the list only, and only with a TTL of 255, so that nobody can send it through a router. BGP itself needs nothing: we call the router.

`Entry.status.addresses` names all machines that announce an address. Several are normal here. There is an alert when none does, and when one has lost a router (`address:<a>/router`).

#### Where GoBGP comes from

GoBGP is the unmodified program of the release, Apache-2.0, as a process of its own. No code of it is in ours.

| | |
|---|---|
| Version | 4.12.0, commit `04c27f1fa3e4` |
| Source | `https://github.com/osrg/gobgp/releases/download/v4.12.0/` |
| `gobgp_4.12.0_linux_arm64.tar.gz` | SHA-256 `f9709506edff175f91afada711b680fafb24cb44717b5fd384ff905c5eddaa81` |
| `gobgp_4.12.0_linux_amd64.tar.gz` | SHA-256 `d8c13378acab82f2c962b1dc865b431f0c3f111cd027099f3b8da3f0a5ec6e8c` |

Both are the same in the release's own list of checksums. The checksums of the archives and of the programs in them are in `node/crates/node/src/bgp.rs`.

**Not `kermanich setup` but the agent gets it**, the first time that the list names its machine with `bgp`, as it gets the image of Envoy. So machines without a core get it the same way, and where nobody uses BGP nothing is downloaded. It lies in `/var/lib/kermanich-node/gobgp-4.12.0/`. Nothing runs whose checksum is not the expected one. A machine without a way out gets the archive by hand into that folder. While GoBGP is missing, status and an alert say so, and the other machines go on.

#### Limits

- **Connections break when the number of machines changes**, also on machines that work: routers spread the callers anew. Resilient hashing on the router makes it less (`route.md` section 6).
- When an agent is replaced or restarted, its machine announces nothing for some seconds. With one machine only, callers notice.
- No password for sessions (TCP MD5 or TCP-AO), and no routers further away than the next network.
- Nothing puts `arp_ignore` back when `bgp` is taken out.
- To change between `l2` and `bgp` interrupts callers: about 8 s until VRRP has the address, because it looks for a stranger first.
- After an update to another version of GoBGP the folder of the one before stays.

#### Prior art read

| Source | What it does | What we do differently, and why |
|---|---|---|
| [metallb/metallb](https://github.com/metallb/metallb), Apache-2.0, `speaker/bgp_controller.go` and `internal/bgp/native` `61ca59c00e7f` | each speaker announces what has a ready endpoint, withdraws when the node has no network, and keeps sessions whose settings did not change | the same. There a speaker that hangs goes on announcing until its own check kills it. Here the guard ends it after 3 s |
| [osrg/gobgp](https://github.com/osrg/gobgp), Apache-2.0, v4.12.0 `e78a9d035be1`, `pkg/server/fsm.go`, `peer.go`, `bfd_server.go`, `bfd_peer.go`, `internal/pkg/table/policy.go` | after a reset it waits 30 s by default. An import policy also concerns our own routes | 2 s, and the policy names the routers |
| RFC 4271 (BGP), 5880 and 5881 (BFD), 7607, 6793 and 7300 (reserved numbers) | sessions, times, TTL 255 | nothing |

#### How it is tested

- `control/src/tests/moving.rs`, in the simulator: who gets which list, the old agent, status and alerts.
- `bgp.rs`, with small programs that stand for GoBGP: the proxy fails, GoBGP dies, hangs just when a route has to go, the agent hangs or dies. And what is downloaded: a wrong archive, a wrong program, no server.
- `moving.rs`, `a_real_router_hears_of_the_machines`: the real GoBGP on two machines and as the router, in network namespaces, IPv4 and IPv6. It runs only if `KERM_GOBGP` names the folder with the programs, and says so if not.
- `e2e/metal/bgp.sh`, on five virtual machines: calls through a router, and how many fail. With `CUTS=10` it only cuts the power of a machine and prints where the time went.

**Measured** on 2026-12-22 with that test, on arm64, from the fault until the router no longer had the route: cable cut 0.8 s (BFD), proxy fails 0.6 s, agent ends 0.04 s, GoBGP killed 0.02 s. An agent that hangs: 3.0 s, with the program that stands for GoBGP. That is what the router knows, not what callers notice.

**What callers notice**, on 2026-12-22 on five virtual machines with amd64, 20 calls a second through the router, first to last call that failed: nothing for a drain, for all cores stopped, for an agent that hangs or starts again, and for GoBGP killed; 0.6 s when the proxy dies; 1.7 s and 2.8 s for two power cuts. For a power cut 0.9 s are expected from BFD (3 × 300 ms) and up to 0.2 s from the test's router.

**Where the time of a power cut goes**, 9 cuts in namespaces with GoBGP 4.12.0 for arm64, counted from the last BFD packet: BFD 0.90 s (up to 1.02 s with 12 programs that only burn CPU beside it), GoBGP under 2 ms, the test's router 0.08 to 0.17 s. No call failed that began more than 50 ms after the kernel had the new way. So the settings give about 1 s.

**The rest was our own proxy.** On five virtual machines with amd64, ten cuts: the router had the new way after 0.90 to 0.99 s, with a core and without one. But the last call that failed began 0.7 to 2.4 s after the cut. All calls that failed after the change had passed the router by then, so they were on a living machine, and its proxy still sent to copies on the dead one. What changed for that is in [`node/spec2.md`](../node/spec2.md), section 12. With `CUTS`, `bgp.sh` now also writes down on the living machines to which copy the proxy sent each of these calls (`hops.py`). 

**Measured again with that change**, on 2026-12-22, the same machines and ten more cuts, five with a core on the lost machine and five without: **no call failed that began after the router had the new way** (before, 4, 2 and 3 in three cuts). The router had it after 0.91 to 1.01 s. What still failed were 3 to 8 calls in each cut, 53 in all, all from the second before, the last one 0.99 s after the cut. That second is BFD (3 × 300 ms) and the router. `bgp.sh` now fails when a call fails later than 1.5 s after a cut. Shorter times for BFD would make it shorter, and a machine that is only busy would then be taken out sooner.

What this does not show: these were virtual machines on one host, GoBGP on Linux as the router, and short `GET` calls. `POST` and gRPC calls that the machine had already received fail: [`node/spec2.md`](../node/spec2.md), section 11.

**Not tested:** a router of another make.

