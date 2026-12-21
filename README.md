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
- [`spec6-protection.md`](spec6-protection.md): what keeps programs away from the control plane, machines without programs, and the audit log in files

## A new release

The folder of a release has all programs for one kind of processor and `manifest.json` with their checksums (`kermanich upgrade pack <folder>` writes it).

```
./kermanich upgrade --from . --plan    # what would be done, in which order
./kermanich upgrade --from .           # one machine after the other, and it stops when something is not well
kermanich upgrade back                 # the programs from before
kermanich upgrade finish               # ends the way back, and allows new formats
```

Run it as root on a member, or anywhere with a key (`kermanich key`). It reaches the other machines over SSH as root, or as `--user` with `sudo`. Programs in containers go on, requests too. OpenBao does not go back, so keep a backup from before. How it works: [`spec4.md`](spec4.md), section 14. Tests with old files and programs: [`compat`](compat).

## The disk with the data is gone

A core in an empty `/var/lib/kermanich` does not start: a new store would lead and build everything again beside what runs. Mount the disk, restore a backup, or with other members take this one out (`kermanich member retire m2`) and let it join again. `/etc/kermanich/store` remembers that there was a store. Remove it only if this machine really begins a new installation.

## Traces

```yaml
kind: Telemetry
name: default
spec:
  traces: {sample: 10%}
  alsoSend: [{to: "http://10.0.0.5:4317"}]     # takes OTLP over gRPC; `protocol: http` for the other way
```

The built-in proxy then sends a span for each request to a port of type `http` or `grpc`, and for each that comes in through a `Route`. Programs only have to pass on the header `traceparent`. Without this object nothing is sent.

## Several installations (build 2)

`/etc/kermanich/state.yaml`, readable for the core, the same list in each installation, and the same file on each member of one:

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
