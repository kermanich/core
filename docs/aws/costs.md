# What it costs

> **This has only met a simulated AWS**, and nothing of this page was carried out in a real account. Take an empty account for it, and look at what it costs each day.

## The machines

In Frankfurt, before tax and traffic, also when nothing runs on it:

| What | Dollars a month, about |
|---|---|
| Three machines `t4g.medium` | 84 |
| Their disks, 40 GiB each | 11 |
| Three public addresses | 11 |
| **Together** | **107** |
| Later, a balancer for your users, with its addresses | 30 more |

Set a budget with an alarm in the account before you begin.

## What your files would cost

```sh skip="needs the machines in AWS. A test does it with a simulated account"
kermanich cloud price targets/prod
```

It takes the public prices for a whole month, without tax and traffic. What it does not know is called `unknown` and is not in the sum. For things that cost only what is used, it gives no number.

## What the account has cost

```sh skip="needs the machines in AWS. A test does it with a simulated account"
kermanich cloud costs --days 7
```

That is the whole account, by day and by service, also what kermanich did not make. AWS is up to a day late, and takes 0.01 dollars for each question. So nothing asks by itself.

Once before that, the owner of the account has to sign in as root and turn on "IAM user and role access to Billing information". Without it the command says so.
