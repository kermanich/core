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

- One machine carries everything for an address. More needs more addresses, or BGP.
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

### After that: BGP

All edges announce the same address to the routers, so all of them work, and a lost one is out in about 1 s with BFD. `route.md` names GoBGP (Apache-2.0) as a separate program. That stays the plan.
