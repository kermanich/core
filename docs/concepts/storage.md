# Storage

A copy of a program has no memory of its own: what it writes is gone with it. What has to stay goes into a [Volume](../reference/kinds/Volume.md). This page helps you to choose one.

## What survives what

| | The program starts again | Its machine dies | You delete a file | You delete the volume |
|---|---|---|---|---|
| Written into the container | gone | gone | gone | – |
| `scratch` | Stays. Gone with the copy | gone | gone | – |
| Volume on the machine | stays | **Waits for the machine.** If it is dead for good, the data is too | In a snapshot, if you make some | 7 days |
| `mode: shared`, NFS | stays | stays, goes on elsewhere | What your server offers | Files stay on your server |
| `class: ceph` | stays | stays, goes on elsewhere | In a snapshot | 7 days |
| `class: aws` | stays | stays, goes on elsewhere in the same zone | In a snapshot | 7 days |

**None of them is a backup.** A program can always destroy its own data, and a fire destroys them all.

## Which one

1. **Can the program do without?** Put the state into a database. Then you can have as many copies as you like, on any machine.
2. **Many copies read and write the same files:** `mode: shared`, with an NFS server of yours.
3. **One copy, and an hour without it is no harm:** the volume on the machine. It is the fastest, and needs nothing else.
4. **One copy, and it has to go on by itself:** Ceph, or EBS in AWS.
5. **The program copies its data itself,** such as a database with replicas: a [StatefulService](../reference/kinds/StatefulService.md) with a volume on the machine for each copy. When one machine dies, the others have the data.

## One writer

A volume that is a disk has one program that writes. A second copy waits until the first one has ended for certain. **"Does not answer" is not "has ended".** With Ceph and EBS the storage itself shuts out the old machine first. For a volume on the machine only a person can say that it is dead, or a [controller that takes its power](../reference/commands.md#kermanich-node-power).

## Encryption

Volumes on machines, on Ceph and on EBS are encrypted. The key is a secret in OpenBao, and the machine has a copy that its TPM protects, if it has one. Files on an NFS server are as they are.

## Growing and room

A volume grows while the program runs, and never gets smaller. All volumes of a machine share one pool. New ones go only to a machine where they fit. When the pool gets full, snapshots go first: [The disk for volumes is nearly full](../alerts/volumes-full.md).

How to set each one up: [Storage](../operate/storage.md).
