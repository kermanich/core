# Addresses for your users

Your users should reach one address, also when a machine dies. There are three ways, and the first needs nothing.

| Way | When a machine dies | Needs |
|---|---|---|
| The addresses of the machines, all of them in DNS | Some users wait until their computer tries the next one | Nothing |
| [An address that moves](#an-address-that-moves) (VRRP) | About 4 seconds of silence | Machines in one network |
| [An address on all machines](#an-address-on-all-machines) (BGP) | About one second until the router knows it | Routers that speak BGP |

Each machine that runs programs has a proxy that knows the way to every service. So it does not matter which one a user reaches.

## An address that moves

Take a free address of the network of your machines, outside of what DHCP gives away. Or two: then two machines work.

```yaml
kind: Entry
name: public
spec:
  addresses: [192.0.2.80, 192.0.2.81]
  announce: {l2: {}}
```

`kermanich why Entry/public` says which machine has which address. The machines settle this among themselves, also while no core is there.

- **IP protocol 112** has to pass between the machines. Otherwise they do not hear each other, and [both take the address](../alerts/address-twice.md).
- **The numbers 200 and following** must not be used by another VRRP router in the same network. `firstNumber` changes them.
- **Only some machines:** label them (`kermanich node label m1 edge=yes`) and write `nodes: {labels: {edge: "yes"}}`.
- It does not work in clouds, over most Wi-Fi, or behind switches that tie an address to a port.
- **Whoever has a machine in this network can take the address away.** Put the machines that take users into a network of their own.

The longest silence for a caller, measured on 2026-12-22 on five virtual machines: 3.4 s after a power cut, 0.4 s when a machine was drained.

## An address on all machines

All machines have the address, and your routers spread the callers.

```yaml
kind: Entry
name: public
spec:
  addresses: [203.0.113.10]
  announce:
    bgp:
      asn: 64512
      peers: [{address: 192.0.2.1, asn: 64601}]
```

**On your router**, which kermanich never changes: each machine is a neighbour with the number `asn` from above, with BFD, and several ways at once (ECMP) are switched on.

- Without BFD a dead machine is noticed after 9 seconds instead of one.
- When the number of machines changes, routers spread the callers anew, and some connections break.
- Passwords for sessions are not supported.

**What callers notice when a machine loses its power:** for about a second, until the router knows it, the calls that it still sends to that machine fail. After that none does. In ten power cuts, with 20 short `GET` calls a second, 3 to 8 calls failed each time, and the router knew it after 0.9 to 1.0 s. Whoever calls should try again. A `POST` or a gRPC call that the machine had already received may have done its work: [what is sent again](../concepts/network.md#from-program-to-program).

> Tested with GoBGP as the router, on virtual machines of one host. No router of another maker was tried yet. Try it with yours before you rely on it: pull a cable and count the failed calls.

## The way out

A new installation is closed: programs reach nothing outside until you say so.

```yaml
kind: NetworkPolicy
name: payments
spec:
  allow:
    - {from: Service/checkout, to: outside, port: 443, why: the payment provider}
```

`kermanich why Service/checkout --to Service/orders` says which line allows a way, or what is missing.

This is about programs. **The ports of the machine itself are not closed by it.** Close them with a firewall of yours, and let [these](../reference/ports.md) through.
