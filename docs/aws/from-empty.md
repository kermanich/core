# The first machines in AWS

Three machines in three zones of an empty account, with kermanich on them.

> **This has only met a simulated AWS**, and nothing of this page was carried out in a real account. Take an empty account for it, and look at what it costs each day.

The way as a whole:

1. The machines, on this page.
2. [Rights in the account](rights.md): first only to read, later to change.
3. [The way in for your users](public.md): a balancer, a name, a certificate.
4. [What it costs](costs.md), before and after. Set a budget with an alarm in the account before you begin.
5. [When something is wrong](trouble.md), and [how all of it goes away again](leave.md).

## What you need

- **An AWS account with nothing else in it.** kermanich can change and delete what the types in your files reach, also things that it did not make. AWS cannot limit that to "ours" for every service. An own account is the wall.
- **A login with administrator rights there**, on your own computer, with the `aws` command. kermanich never asks for this login and never sees it. It is needed three times: for the machines, for the rights, and at the end.
- **The programs of kermanich** on your computer, as in [First service on one server](../try/first-service.md#what-you-need).
- **A key for SSH.** `ssh-keygen -t ed25519` makes one.

## 1. The first machines

On your computer. `192.0.2.7` stands for your own address: SSH is allowed from there and from nowhere else.

<!-- test m1
[ -e /root/.ssh/id_ed25519.pub ] || ssh-keygen -q -t ed25519 -N '' -f /root/.ssh/id_ed25519
-->

```sh m1
cd /root
kermanich cloud start aws --installation prod --region eu-central-1 \
  --ssh-key ~/.ssh/id_ed25519.pub --ssh-from 192.0.2.7/32
```

```out
kermanich-prod-start.yaml has a network, three machines in three zones, bare with Debian 13, and a role for them that may do nothing yet.
…
  aws cloudformation deploy --region eu-central-1 --stack-name kermanich-prod-start …
…
  aws cloudformation describe-stacks --region eu-central-1 --stack-name kermanich-prod-start …
…
```

This only writes a file for CloudFormation, a service of AWS that makes everything in such a file and can delete it all again. Look at it. Then run the two commands that were printed. The first one makes the machines, and **from then on it costs money**. The second one shows the addresses of each machine, first the one inside the network and then the public one. Below stand `Network`, `Subnets` and `SecurityGroup`: keep them for [the way in](public.md).

- `--members 1` makes one machine to begin with. The same command with `--members 3` makes three of it later, and the first one stays.
- `--trial` takes cheap machines that AWS can stop at any time. For trying it out only.
- `--machine` and `--processor` choose another type. They have to fit each other.

CloudFormation stays the owner of these machines. kermanich can neither change nor delete them.

## 2. kermanich on them

From here on it is the same as on servers of your own: [Install a production cluster](../operate/install.md), from step 3 on. What is different in AWS:

- The user for SSH is `admin`, and `sudo` makes you root.
- `<address>` is the one inside the network. It begins with `10.80.`
- `--store-disk` is the smaller disk in `lsblk`, the empty one of 10 GiB.
- The machines may already reach each other on the ports that they need. Nobody else can.

```sh skip="needs the machines in AWS"
lsblk
sudo /home/admin/kermanich/kermanich setup --from /home/admin/kermanich \
  --installation prod --address <address> --store-disk /dev/<disk>
```

Take the [recovery keys](../operate/install.md#4-take-the-recovery-keys-away) away, and add the other two machines. The disks of a machine go with the machine, so set up the [backup](../operate/backup.md) before anything else runs here. Let it write into a bucket of **another** account.

## More room later

- **A stronger or a fourth member** comes from you and not from kermanich, because it must never be able to delete one.
- **Machines that only run programs** can come from a [NodeGroup](../reference/kinds/NodeGroup.md). They need [an image with kermanich in it](image.md), which you make yourself. A change of the group counts for new machines only. With `aws.role` in the group its machines join by themselves. That has run only with a simulated AWS. Without it a person has to accept each one.
- **A machine of a group that vanishes from the account** is not replaced by itself. Its programs start on other machines as after any loss. kermanich finds within a day that the instance is gone, and then asks whether to make a new, empty one (`kermanich status`).
- **Disks that follow a program** to another machine of the same zone: [Volume](../reference/kinds/Volume.md) with `class: aws`. They need a NodeGroup with at least two machines in one zone. The first machines never get such disks: kermanich may not touch them, and each stands in a zone of its own. The plan says so. On the first machines use a volume without `class`, with a [backup](../reference/kinds/Volume.md).

Then go through [Before real users come](../operate/go-live.md).
