# Real machines: power as a proof, and addresses that move

`fence.sh` cuts a machine off the network, and looks whether the core takes its power through a management controller, and only then starts the numbered copy elsewhere. Then it does the same with a controller that lies.

It needs three members without programs and two machines that run them, as `../protect/closed.sh` leaves them behind, and `kerm-redfish`, built for the host of the machines:

```
cd redfish && cargo build --release --locked
NAME=kerm-closed ../protect/closed.sh <programs>
NAME=kerm-closed BMC=<address of this host that the machines reach>:8443 ./fence.sh <folder with kerm-redfish>
```

- `limactl` switches the machines (`stop -f`, `start`, `list`). Another program with that name and the same commands will do.
- **For the automatic way the machines need a UUID in their firmware**, for QEMU `-uuid <different for each>`. Without one the core cannot know that controller and machine belong together, so the script signs instead, and says so.
- Most of the time it waits, because a lost machine is given its time.

`redfish/` is the controller: the small part of Redfish that kermanich uses, with a certificate of its own and a fresh login at each start. The file `mode` in its folder makes it lie (`liar`), ignore orders (`deaf`) or say nothing (`silent`).

## Addresses that move

`address.sh` gives `m3`, `m4` and `m5` three addresses that move between them (VRRP). `m1` calls one of them ten times a second, while a machine loses its power, an agent hangs, ends or is replaced, a proxy dies, a machine is drained, the machines do not hear each other, and every core is stopped. At the end it prints the longest time without an answer for each.

```
NAME=kerm-closed ../protect/closed.sh <programs>
NAME=kerm-closed ./address.sh
```

The machines have to be in one network on `eth0`, and it must let ARP, multicast and protocol 112 through. It takes about 12 minutes, most of it for machines that start again.

## Addresses that every machine announces

`bgp.sh` lets `m3`, `m4` and `m5` announce one address to a router with BGP. `m1` calls it twenty times a second through that router, while a machine loses its power, an agent hangs or starts again, GoBGP or a proxy is killed, a machine is drained, and every core is stopped. At the end it prints for each how many calls failed, and the time from the first to the last of them.

```
NAME=kerm-closed ../protect/closed.sh <programs>
NAME=kerm-closed ./bgp.sh <folder with gobgp_4.12.0_linux_amd64.tar.gz>
```

- It works after `address.sh` too, and leaves the machines with `announce.bgp`.
- The router is a network of its own on `m2` (`router.sh`), with the addresses `10.77.0.250` and `fd77::250` (`ROUTER`, `ROUTER6`). It has a hardware address of its own on the wire of `eth0`, which the host has to let through. GoBGP speaks there, and a small program gives the kernel its ways ten times a second, so up to 0.2 s of each number are its own.
- `CUTS=10 NAME=kerm-closed ./bgp.sh <folder>` only cuts the power of `m5`, ten times, every second time without a core. For each cut it prints when the last BFD packet came, when BFD and GoBGP gave the session up, when the kernel had the new way, and when the first and the last call failed (`trace.py` on the router, `line.py`). For each call that failed after the kernel had the new way it also says to which copy the proxy sent it (`hops.py` on `m3` and `m4`).
- `m3` gets GoBGP from the folder. `m4` and `m5` download the same archive from GitHub, so they need a way out.
- One caller, on the same wire, and GoBGP on both ends. A router of another make is not tested by this.
