# The programs for AWS on virtual machines

`run.sh` sets up two members with the broker and the engine for AWS, and with a simulated account on each machine. Nothing here reaches AWS.

```
./run.sh <folder with the Linux programs, aws.types and kermanich-aws-sim>
OLD=<folder with a release without parts for AWS> ./run.sh <folder>
```

The path of a person: `kermanich cloud connect aws`, the file with the rights applied to the simulated account, `kermanich doctor aws`, `--write`, a queue and a network, and `kermanich cloud disconnect aws`, all without a stored key. In between: `kermanich cloud price` and `kermanich cloud left`, and `kermanich import aws --terraform` with the way back. Terraform itself does not run here, only what `terraform show -json` would say. [`real`](real) has the scripts for a real account. It also looks that both programs are off without an account and on with one, that only the broker reaches the key and the role of the machine, that they come back after a kill, that a new member gets the account, and with `OLD` that an upgrade brings them and the way back takes them off.

`volume.sh <folder>` moves a disk of EBS between two machines. The kernel of a third one offers a file as an NVMe disk with the name and number of EBS, wherever the simulated account says that it is attached. So agent, encryption, file system and program are real. The steps are those of [`real/volume.sh`](real/volume.sh).
