# kermanich core

The control plane: store, plans, deletion gate, Git sync and the command line. Also holds the end-to-end tests. Part of [kermanich](https://github.com/kermanich/design/blob/main/IDEA.md), a planned replacement for Kubernetes and Terraform Enterprise.

**Build 1 works for development, not for production:** the 12 steps of the [end-to-end test](e2e/build1) pass on Debian 13 (arm64). What it lacks is in [`CUT1.md`](CUT1.md), what we learned in [`LESSONS1.md`](LESSONS1.md). The specs say what each 8-hour build will produce. Numbers count builds of the whole system, so some are missing here.

**Builds 2 and 4 work on three test machines:** careful rollouts over several installations, signed approvals, a replicated store, joining and leaving machines. GitHub was only simulated. What they lack is in [`CUT2.md`](CUT2.md) and [`CUT4.md`](CUT4.md), what we learned in [`LESSONS2.md`](LESSONS2.md), and what a review found in [`REVIEW2.md`](REVIEW2.md).

**Build 3 works against a simulated AWS and has never seen a real one.** `kermanich import aws`, `status aws` and `doctor aws` are described in the [`aws`](https://github.com/kermanich/aws) repository.

- [`spec1.md`](spec1.md): build 1
- [`spec2.md`](spec2.md): build 2
- [`spec3.md`](spec3.md): build 3
- [`spec4.md`](spec4.md): build 4
- [`spec5.md`](spec5.md): build 5

## Several installations (build 2)

`/etc/kermanich/state.yaml`, readable for the core, the same list in each installation:

```yaml
repository: ssh://git@git.example/state.git    # where installations tell each other how runs go
key: /etc/kermanich/git/key                    # may push there
installations:                                 # public line of /var/lib/kermanich/state.key.pub of each
  dev: "ssh-ed25519 AAAA…"
  eu: "ssh-ed25519 AAAA…"
commits:                                       # repositories in which the core may raise a pin
  - repository: "ssh://git@git.example/shop.git"
    branch: main
    key: /etc/kermanich/git/key
    pullRequest: true                          # here only by pull request, whatever another installation asks
github:                                        # only for plans on pull requests
  app: "12345"
  key: /etc/kermanich/github.pem
  repositories: [{name: acme/shop, repository: "https://github.com/acme/shop.git"}]
```

Write the address of a repository the same way everywhere. Every installation listed here may take over a run when its home is silent for 10 minutes, so list only those that you trust. [`e2e/build2/repo`](e2e/build2/repo) has a `TargetSet` and a `Promotion` that work.

Have three approvers for `/`: adding or removing one takes two signatures, so two people of whom one has lost the key can change nothing.

To let data go: `kermanich approver add <name> <key.pub>`, then `kermanich approve op-…`. If the key is on another machine: `approve op-… --print` here, `kermanich sign <content>` there, and `approve op-… --content <content>` here with the signature on standard input.

Licence: Apache-2.0.
