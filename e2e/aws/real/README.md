# In a real account

What a simulator cannot say. **This costs money, and none of it has run yet.** Take an account that is used for nothing else.

```
ACCOUNT=<its number> EMPTY=<folder> ./run.sh <folder with the Linux programs for arm64, aws.types and OpenBao> [stages]
```

`EMPTY` has `kermanich-aws-empty` for your computer, and `aws.types`. Only `files` does without it.

**The login** has to be an administrator and has to renew itself until the end, because the end takes everything away again. Name it with `AWS_PROFILE`. The scripts write no key into a file. If a policy of your organisation limits the account, it has to allow:

- `ssm:GetParameter` and `ssm:GetParameters` on `arn:aws:ssm:*::parameter/aws/service/debian/*`: AWS looks up the image of Debian there. Every stage needs it.
- that this login makes and deletes roles called `kermanich-trial-<number>-…`, and the writer among them such under the path `/kermanich/trial-<number>/`. Every stage but `files` needs it.
- `secretsmanager:CreateSecret`, `TagResource`, `RotateSecret` and `GetSecretValue` on secrets called `rds!db-…`, only for `database`: RDS keeps the password there.

Run the stages in this order, each one alone first. Everything is made for one installation called `trial-<number>`, and goes at the end of the run, also after a mistake or Ctrl-C.

**Nobody has to watch it.** `watch.sh` stands beside the run in a session of its own. When the time for the stages is over, when it is an hour before `UNTIL` (02:00), or when the run has died, it stops what is left of it and starts `clean.sh`, up to twelve times, until AWS shows nothing any more. The run does not begin if its stages could take longer than that. The computer has to stay awake, with its network and the login. What happened stands in `~/kermanich-trials/`. `./test.sh` tries all of this in a minute, with stand-ins and without an account.

| Stage | What it proves | Time | Dollars |
|---|---|---|---|
| `files` | AWS takes the file for the first machines, and finds Debian's image | 2 min | 0 |
| `machine` | network, spot machine, `setup`, `cloud connect` with the role of the machine, `doctor aws` | 20 min | 0.02 |
| `objects` | 13 types made, changed and deleted with the writer's own rights. What a stolen writer is refused. Prices before, costs after, `cloud left` | 30 min | 0.03 |
| `terraform` | 8 resources made by Terraform or OpenTofu, taken over with an empty plan, and given back with one | 30 min | 0.02 |
| `group` | an image with our programs is made. Two machines join by themselves with what AWS says about them. One goes without a signature | 40 min | 0.03 |
| `volume` | a disk of EBS and its program move from one machine of the group to the other: when a machine is emptied, and when somebody has stopped it in AWS. It grows while the program runs. It stays without a signature | 60 min | 0.05 |
| `wayin` | a balancer reaches our proxy, and with `ZONE` and `NAME` a public name with a test certificate. The account has to be allowed to make balancers | 40 min | 0.05 |
| `database` | the smallest PostgreSQL, that it stays without a signature, and its last snapshot | 60 min | 0.05 |
| `OUTSIDE=<ssh target>` | a member that is not in AWS connects with a certificate for an hour | 5 min | 0 |

The later ones need `machine` and start it themselves, and `volume` also `group`. All of them in one run: about 5 hours and 0.30 dollars. The dollars are worked out from list prices for Frankfurt of 2026-12-22, with twice the time as room. If a machine is forgotten, it costs about 0.80 dollars a day, a balancer 0.90, the database 0.60.

**By hand**, when the computer was off: `ACCOUNT=… ./clean.sh trial-<number> <folder>`, with the folder of `EMPTY`. It needs only the login, and neither the machine nor the files of that run. It ends the machine first, then takes away what carries the mark of that run, then both stacks, and asks AWS whether anything is there. `run.sh` prints this command at its start.

The steps of `volume` stand in `volume.sh`. [`../volume.sh`](../volume.sh) runs the same ones on virtual machines with a simulated account.
