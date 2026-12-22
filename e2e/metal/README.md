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
