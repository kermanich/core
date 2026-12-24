# An image for machines that join by themselves

A [NodeGroup](../reference/kinds/NodeGroup.md) makes machines in EC2, and they join without a person. For that they need an image that has kermanich in it already. You make it once for each release.

> **No machine was ever started from such an image in a real account.** `kermanich setup --image` ran on a virtual machine that then joined an installation as any other machine does, with a token. That machines of a group join by themselves was only tried with a simulated AWS. The commands of `aws` on this page were not run.

## What you need

- The [first machines](from-empty.md) and the [rights to write](rights.md#2-let-it-change-things).
- From the first page: one of the `Subnets`, and the `SecurityGroup`.
- The programs of kermanich **for the processor of the group**, in a folder. `t4g`, `c7g` and others with a `g` are ARM. Take the same release that your members have.

## 1. A machine to make it from

On your computer. It costs less than 3 cents an hour, and goes again at the end.

```sh skip="needs an account of AWS"
aws ec2 run-instances --instance-type t4g.small --key-name kermanich-prod \
  --image-id resolve:ssm:/aws/service/debian/release/13/latest/arm64 \
  --subnet-id <subnet> --security-group-ids <group> --associate-public-ip-address \
  --metadata-options HttpTokens=required \
  --query 'Instances[0].InstanceId' --output text
aws ec2 describe-instances --instance-ids <instance> \
  --query 'Reservations[0].Instances[0].PublicIpAddress' --output text
scp -r kermanich admin@<public address>:
ssh admin@<public address>
```

For Intel and AMD write `amd64` in place of `arm64`, and another type, such as `t3.small`.

## 2. kermanich on it

On that machine:

```sh skip="needs an account of AWS. A test does it on a virtual machine"
sudo kermanich/kermanich setup --image --from kermanich
```

It installs the packages of Debian and the programs, and then stops. Nothing of kermanich runs there, and the machine has no name and no keys, because every copy of it would have the same ones. On a machine that belongs to an installation the command refuses.

If the folder is a release, its signature is checked first. Programs that you built yourself have none, and the command says so.

## 3. What must not be in it

Still on that machine. Put in the public key of the user who runs `kermanich upgrade` on your member, or no later upgrade can reach these machines. It takes the place of yours:

```sh skip="needs an account of AWS"
rm -r kermanich
echo '<public key of the member>' > ~/.ssh/authorized_keys
sudo cloud-init clean --logs --machine-id
exit
```

`cloud-init clean` takes away what this machine got at its first start, also its ID, which every copy would have otherwise. Do not start this machine again before the image is made.

**Put no password and no token into it.** Whoever can use the image can read everything in it.

## 4. The image

On your computer:

```sh skip="needs an account of AWS"
aws ec2 create-image --instance-id <instance> --name kermanich-1 --query ImageId --output text
aws ec2 wait image-available --image-ids <image>
aws ec2 terminate-instances --instance-ids <instance>
```

It takes some minutes. If `wait` gives up, run it again. An image costs about 5 cents a month for each GiB that is used.

## 5. The group

In the folder of your target, such as `targets/prod`:

```yaml
kind: NodeGroup
name: workers
spec:
  class: aws
  machines: 2
  aws:
    type: t4g.small
    image: ami-0123456789abcdef0
    subnet: subnet-0123456789abcdef0
    securityGroups: [sg-0123456789abcdef0]
    role: workers
```

`role` is the name of a role without any rights. AWS vouches with it for each machine, and so it can join without a person.

```sh skip="needs an account of AWS"
sudo kermanich cloud connect aws --account 123456789012 --region eu-central-1 \
  --write --from targets/prod
kermanich plan targets/prod
kermanich apply targets/prod
kermanich node list
```

The first command prints another one for you and your login, because a role for machines is a new right.

## When a machine does not join

`kermanich status` says why, if the machine has asked. If it has not, look on the machine itself: `/var/log/cloud-init-output.log` has what its first start said, and `journalctl -u kermanich-node` what the agent hears. Usual reasons:

- The security group does not let the machines reach each other on [these ports](../reference/ports.md).
- The group is in a network from which the members cannot be reached. Machines behind a NAT gateway do not reach members in another network.
- The image is for the other processor, or it is [two releases older](#after-an-upgrade) than the members.

## After an upgrade

- **The machines that are there** get the new release from `kermanich upgrade --user admin`, as all others do.
- **New machines come from the image.** An image that is one release older than the members still works. One that is two releases older does not: the members refuse such a machine, and its journal says so. So make a new image after each upgrade, and write its ID into the file. That changes nothing about the machines that are there.
- **Take the old image away** when no file names it any more: `aws ec2 deregister-image`, and `aws ec2 delete-snapshot` for its disk. As long as it lies there it costs money.
