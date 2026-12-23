# Adding machines

`join.sh` does on four virtual machines what the guide tells a person:

- `kermanich member add m2` in a terminal of the first machine, the printed command on the second one, and the code back;
- somebody uses a stolen token before the right machine does;
- a third member joins without a terminal;
- a machine that only runs programs joins with `kermanich node add`, becomes a member, and another member becomes such a machine (`kermanich member leave`), the first one with the lead too;
- a member loses the disk of its store, is retired, and comes back;
- a machine is called dead with `kermanich node confirm-dead`;
- one of four members is left, and goes on with `kermanich member alone`.

```
./join.sh <folder with the Linux programs>
```

It takes clones of `kerm-base` (`NAME` is the beginning of their names) and deletes them at the end, unless `KEEP=1`. The way with the keys in a file is in `../protect/closed.sh`.

`local.sh` needs no virtual machine, only root on one Linux machine: a real core, the real command in a terminal, and the asking half of setup, each in folders and a network of their own. It covers the codes, the stolen token, and a core that starts again in the middle. Packages, units and OpenBao are not in it.
