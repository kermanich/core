# Adding machines

`join.sh` does on four virtual machines what the guide tells a person:

- `kermanich member add m2` in a terminal of the first machine, the printed command on the second one, and the code back;
- somebody uses a stolen token before the right machine does;
- a third member joins without a terminal;
- the lead of the core goes from each of three members to each other one (`kermanich member hand-over --to m2`), while all three take orders;
- a machine that only runs programs joins with `kermanich node add`, becomes a member, and another member becomes such a machine (`kermanich member leave`), the first one with the lead too;
- a member loses the disk of its store, is retired, and comes back;
- a machine is called dead with `kermanich node confirm-dead`;
- one of four members is left, and goes on with `kermanich member alone`.

```
./join.sh <folder with the Linux programs>
```

It takes clones of `kerm-base` (`NAME` is the beginning of their names) and deletes them at the end, unless `KEEP=1`. The way with the keys in a file is in `../protect/closed.sh`.

`lost.sh` is about secrets that only the lost members had, also on four virtual machines, one of which only runs programs:

- the OpenBao of one member is cut off (its port 8201 is closed, the core goes on): the list says so, and `retire` is refused;
- 300 values are stored without it. `kermanich member alone` is refused there, and names what is missing;
- the port is open again, and that member gets everything as a whole copy;
- it is cut off again, a new value, a made one and the key of an encrypted volume are stored, and the two others never come back: `kermanich member alone --without-secrets`. The programs that have the secrets go on, also after a new start of their machine, new ones wait, and each lost thing is set again.

`local.sh` needs no virtual machine, only root on one Linux machine: a real core, the real command in a terminal, and the asking half of setup, each in folders and a network of their own. It covers the codes, the stolen token, and a core that starts again in the middle. Packages, units and OpenBao are not in it.
