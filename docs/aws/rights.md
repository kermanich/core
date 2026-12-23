# Rights in the account

kermanich gets a role that reads and, if you want it, a second one that writes. No key is stored anywhere.

> **This has only met a simulated AWS**, and nothing of this page was carried out in a real account. Take an empty account for it, and look at what it costs each day.

Who needs what later:

| Who | May | Where the login is |
|---|---|---|
| You, as administrator | everything | with you only |
| The role of the machines | take on the two roles below, nothing else | in AWS. No key exists |
| The role that reads | read settings, change nothing | lent for an hour each time |
| The role that writes | change what the types in your files need, never its own rights | lent for an hour each time. It exists only when you want it |

## 1. Let it read

On one member. Take the number of your account:

```sh skip="needs the machines in AWS. A test does it with a simulated account"
cd /root
sudo kermanich cloud connect aws --account 123456789012 --region eu-central-1
```

It writes a second file for CloudFormation, with the role that reads, and tells all members about the account. For that it reaches the other members over SSH, as `kermanich upgrade` does. Then it prints the command for you. Copy the file to your computer, look at the rights in it, and run the command there with your login.

After that, on the member:

```sh skip="needs the machines in AWS. A test does it with a simulated account"
kermanich doctor aws --account 123456789012 --region eu-central-1
kermanich doctor
```

The first asks AWS which rights are there and names those that are missing. The writer is "not allowed", which is right for now.

You can stay here as long as you like: kermanich reads and compares, and changes nothing. If things exist in the account already, [take them over](../try/from-terraform.md) now.

## 2. Let it change things

First write down what you want, because the rights follow from it. The folder of a target:

```yaml part
target: 01kd1zq8m4s6v0x2y4z6a8b0c6
installation: prod
namespace: /shop
aws: {account: "123456789012", region: eu-central-1, manage: true}
```

And an object in it, such as a queue. Its kind and its fields are those of CloudFormation:

```yaml
kind: AWS::SQS::Queue
name: orders
spec: {VisibilityTimeout: 60}
```

`--write` adds the second role, and `--from` names the folders whose kinds need rights:

```sh skip="needs the machines in AWS. A test does it with a simulated account"
sudo kermanich cloud connect aws --account 123456789012 --region eu-central-1 \
  --write --from targets/prod
```

It prints a command again, for you and your login. Then look at the price, plan and apply:

```sh skip="needs the machines in AWS. A test does it with a simulated account"
kermanich doctor aws --account 123456789012 --region eu-central-1
kermanich cloud price targets/prod
kermanich plan targets/prod
kermanich apply targets/prod
```

- **`cloud price`** takes the public prices for a whole month, without tax and traffic. What it does not know is called `unknown` and is not in the sum. For things that cost only what is used, it gives no number.
- **A new kind needs new rights.** `doctor aws` names what is missing. Run the command above again, with the folder of the new kind behind `--from`, and apply the new file. The rights for kinds that are in use already stay in it by themselves.
- **To take writing away**, run it without `--write` and apply that file.
- **What holds data** is never deleted without a [signature](../operate/approvals.md), whatever the rights allow.

## Somebody has broken in

The rights end in the account, not on the machines. Delete the stack with the two roles, with your own login:

```sh skip="needs the account"
aws cloudformation delete-stack --region eu-central-1 --stack-name kermanich-prod-access
```

Logins that were lent before that still count for up to an hour. If the stack cannot be deleted, roles that kermanich made are still there. `aws iam list-roles --path-prefix /kermanich/prod/` names them. Delete those first.
