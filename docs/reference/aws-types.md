# Types of AWS

Besides the kinds of kermanich you can write objects of AWS directly, such as a queue or a network. This page says which, and how you find their fields.

> All of it has only met a simulated AWS so far.

```yaml part
kind: AWS::SQS::Queue
name: jobs
spec:
  QueueName: shop-jobs
  VisibilityTimeout: 60
```

The target needs an [account](kinds/Target.md): `aws: {account: "123456789012", region: eu-central-1, manage: true}`.

## Which ones

**1,861 of the 1,957 types that AWS publishes.** They are those of CloudFormation, with the same names and fields. The others cannot be made through the interface that we use, Cloud Control. kermanich can read some of them and says so.

Find the fields of one:

```sh skip="needs the types of AWS in the installation"
kermanich explain AWS::SQS::Queue
kermanich explain AWS::SQS::Queue.VisibilityTimeout
```

It says what each field takes, whether it is needed, and what a change does: in place, or only with a new object.

## How well we know them

| | Types |
|---|---|
| Looked at one by one, with their defaults and operations, and tried against the simulated AWS | 10 |
| Only from the description that AWS publishes | all others |
| Every field changed once in a real account | **none yet** |

Those that we looked at: `AWS::EC2::SecurityGroup`, `AWS::EC2::Subnet`, `AWS::EC2::VPC`, `AWS::IAM::Role`, `AWS::KMS::Key`, `AWS::RDS::DBInstance`, `AWS::RDS::DBSubnetGroup`, `AWS::Route53::RecordSet`, `AWS::S3::Bucket`, `AWS::SQS::Queue`.

## Kinds of kermanich that use them

You mostly do not need the types. These kinds make them for you, with safe settings: [Bucket](kinds/Bucket.md), [Volume](kinds/Volume.md), [Entry](kinds/Entry.md), [Domain](kinds/Domain.md) and [NodeGroup](kinds/NodeGroup.md), each with `class: aws`.

## What needs a signature

Each type stands on [a list](https://github.com/kermanich/aws/blob/main/data-types.yaml): does it hold data? A delete of one that does waits for a [signature](../operate/approvals.md). **A type that is not on the list, or of which nobody was sure, counts as data.** One that is not on the list yet, because AWS has only just added it, is also only read in a real account and not written. You need no signature for a security group, and you do for a table of DynamoDB.

An AI has read that list, and no person has checked all of it. Look at the types that you use before you rely on it.

## Rules

- **AWS sees one change at a time for each object**, and kermanich waits as long as AWS asks.
- **What somebody changed by hand is reported.** With `drift: correct` in the target it is put right, where nothing can be lost.
- **A change that needs a new object is refused.** Make a second one and move over.
- **Objects refer to each other** with `{from: AWS::EC2::Subnet/a}`. AWS gives the ID, and kermanich puts it in.
- **Something that exists already** you take over with `adopt`: [Coming from Terraform](../try/from-terraform.md).
