# Power as a proof, on virtual machines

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
