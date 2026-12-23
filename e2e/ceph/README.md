# Volumes on Ceph, on virtual machines

`run.sh` makes a small Ceph cluster, puts a volume on it, and cuts the machine that writes to it off the network. The volume has to go on elsewhere with all its content, and nothing that the old machine still wanted to write may arrive. A snapshot that was made while the program wrote has to go along, and becomes a new volume on the other machine. Then an image is deleted, and two copies with a number move with their disks.

```
KEEP=1 PARTS=" " MEMORY=3 NAME=kerm-ceph ../care/run.sh <folder with the Linux programs and kerm-e2e>
NAME=kerm-ceph ./run.sh
for i in 1 2 3 4 5; do limactl delete -f kerm-ceph-$i; done
```

- Five machines with 3 GiB each: m1 to m3 have the members of the store and one OSD each, m4 and m5 run the programs. Three OSDs in files of 8 GiB, which are sparse.
- `cluster.sh` installs Ceph from Debian (18.2). One monitor, no manager: a cluster for this test and nothing else.
- It took about 15 minutes with the machines before the snapshots, the deleting and the numbered copies were added. These have not been run yet. `REUSE=1` takes the Ceph cluster that an earlier run has left.
- `limactl` runs commands in the machines (`shell`). Another program with that name and command will do.
