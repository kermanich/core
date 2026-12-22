# Own machines: power as a proof, and an address that moves

What bare metal needs from the core and has no cloud to ask for. Sections 1 to 8 are built. Section 9 is a design, and nothing of it is built.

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
- Outgoing calls now also accept TLS 1.2, because many controllers have nothing newer. That holds for web hooks, certificates and backups too. Between our own programs it stays TLS 1.3 only.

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

## 9. An address that moves (design, not built)

**Goal:** callers use one address, such as `10.0.0.80`. It is on one edge machine at a time, and when that machine fails, another has it within a few seconds. For a flat network, without a router that speaks BGP.

```yaml
kind: Entry
name: public
spec:
  addresses: [10.0.0.80, 10.0.0.81, "2001:db8::80"]
  nodes: {labels: {edge: "yes"}}     # default: every machine whose proxy serves
  announce: {l2: {}}
```

Several addresses are shared out over the edges, so that more than one of them works. With one address the others stand by.

### Who decides

The core, as the leader, gives each address to one edge with a **lease**. The edge asks for it again every second over the connection it has.

| Rule | Why |
|---|---|
| The lease lasts 5 s. The edge counts from the moment it **sent** the request | no clock is compared with another one. Only the speed of two clocks matters |
| The leader answers only after a majority has confirmed, after the request came, that it still leads | an old leader cannot renew what a new one gives away |
| The core gives the address to another edge when the old one says it has taken it off, or when it is proven off (sections 4 and 5), or 6 s after the last answer | the second in between is for clocks that run up to 20 % apart |
| A new leader waits 6 s before it gives any address to somebody else | it does not know what the old one answered last |
| Only the holder is stored, not each renewal | one write for each move, none per second |
| **The kernel takes the address off by itself:** it is set with a life of 5 s (`valid_lft`), and each renewal sets it again | a dead or hanging agent cannot keep it |
| The holder gives it back at once when its proxy does not work, on a drain, and before an update of the agent | then the move takes well under a second |
| It stays where it is when a better edge comes back | each move breaks connections |

**After a loss** callers wait about 6 to 7 s *(estimate: the rest of the lease, one answer, one announcement)*. VRRP takes about 4 s. Connections that were open break in every case.

### When the core is away

This is the price of a strict lease, and the only real choice here. Without a core nobody renews, so the address would vanish after 5 s, although every program still runs. This breaks "what a node was told to run, it keeps running without the core".

**Recommended: a named deputy.** Each lease names one other edge.

1. If the core does not answer, the holder asks the deputy each second, inside the tunnel: "promise not to take it for the next 5 s". With the promise it keeps the address.
2. A deputy that hears the core itself promises nothing. Then the holder is the one that is cut off, and its lease ends.
3. A deputy that has promised refuses the address from the core until the promise has run out.
4. The core moves the address without the holder's word **only to the deputy**. Anybody else gets it when holder or deputy has answered, or one of them is proven off. Another deputy counts from the moment the holder has confirmed it.

So there are never two holders. The address goes away only if the core **and** the deputy are both out of the holder's reach. The price: if holder and deputy are cut off together, the address stays with them until a person or a power-off decides.

| | Never two holders | Core away | Core and deputy away |
|---|---|---|---|
| lease only | yes | address gone after 5 s | gone |
| **lease and deputy** | yes | stays, but moves to nobody | gone |
| VRRP, as `route.md` says now | no | stays, and moves | stays |

`route.md` section 6 says today that we write VRRP ourselves, that two holders do no harm, and that a takeover needs no core. The order for this work says the opposite: decided by the core, never two holders. **`route.md` has to be changed with it.** What VRRP does better is a loss of an edge while the core is away. What it does worse: with a half-broken switch both edges answer, and callers jump between them for as long as it lasts.

### On the edge

- The address goes to the interface that has a network it belongs to. None: the edge says so and gets no lease.
- **Before the first use** it asks the network whether somebody else has it (ARP probe, and duplicate detection for IPv6). If so, it is not taken, and `status` names the hardware address. This also finds a printer with the same address.
- After a move that check is left out, because the old holder is known to be off it, and it would cost seconds.
- **Announcing:** a gratuitous ARP, as request and as reply, or an unsolicited neighbour advertisement with `override`. At once, then every 1.1 s for 5 s, then once a minute.
- The kernel answers for the address, on that interface only (`arp_ignore=1`, `arp_announce=2`). Envoy listens on every address already.
- Agent in Rust, over `AF_PACKET` and netlink. No new program, no new licence.

### Limits

- One edge carries everything for an address. More needs more addresses or BGP.
- Callers in the same network that ignore gratuitous ARP keep the old hardware address until their own entry runs out. We use the machine's own one, not a virtual one as VRRP has, because many switches and hypervisors refuse a second one on a port.
- It does not work in clouds, over most Wi-Fi, and behind switches that tie addresses to ports.
- A virtual machine that is stopped from outside and goes on later may have the address for the rest of its 5 s.

### Prior art read

| Source | What it does | What we do differently, and why |
|---|---|---|
| [metallb/metallb](https://github.com/metallb/metallb), Apache-2.0, `internal/layer2/announcer.go` and `speaker/layer2_controller.go` `3db6aab`, `internal/layer2/arp.go` and `ndp.go` `c99a214` | every speaker works out the same winner by hash from the members it sees, without a lease. Answers ARP itself. Announces at once and every 1.1 s for 5 s, as request and reply | speakers that see different members have two winners. We take over the way of announcing, not the way of choosing. The best one wins there again when it comes back; here the holder keeps it |
| [kube-vip/kube-vip](https://github.com/kube-vip/kube-vip), Apache-2.0, `pkg/arp/arp.go` `be536ea`, `pkg/vip/arp.go` `172d53f`, `pkg/vip/address.go` `fd5d59c` | a Kubernetes lease chooses. The address is on the interface and announced every few seconds. It may stay after the lease is lost (`PreserveVIPOnLeadershipLoss`). It uses a life of 60 s for addresses that come from DNS | the life in the kernel is the safety itself here, not only for DNS |
| [kubernetes/client-go](https://github.com/kubernetes/client-go), Apache-2.0, `tools/leaderelection/leaderelection.go` `4563439` | says itself that it "does not guarantee that only one client is acting as a leader". Only looks at its own clock | the same view of clocks. In addition the leader proves itself for each answer, and the kernel enforces the end |
| [acassen/keepalived](https://github.com/acassen/keepalived), GPL: only the manual, `doc/man/man5/keepalived.conf.5.in` `2222f5b` | VRRP. Announces again after 10 s, and every minute if told so. `nopreempt` keeps the address where it is | no code read or taken. We keep the repeat and the staying |

ARP probes (RFC 5227), neighbour discovery (RFC 4861) and VRRP (RFC 9568) are described here from memory. They are read before building.

### How it is tested

The simulator gets a network that loses, delays and splits, clocks that run up to 20 % apart, cores that die, and agents that hang. The rule after each step: at most one kernel has the address. On the test host: three edges, a caller each 100 ms, and the power of the holder cut, its cable pulled, its agent stopped (`SIGSTOP`), and the core stopped as a whole.

### After that: BGP

All edges announce the same address to the routers, so all of them work, and a lost one is out in about 1 s with BFD. No lease is needed, because several holders are what one wants. `route.md` names GoBGP (Apache-2.0) as a separate program. That stays the plan. An edge takes its route back when its proxy does not work, and keeps announcing without the core.
