# kermanich core

The control plane: store, plans, deletion gate, Git sync and the command line. Also holds the end-to-end tests. Part of [kermanich](https://github.com/kermanich/design/blob/main/IDEA.md), a planned replacement for Kubernetes and Terraform Enterprise.

**Build 1 works for development, not for production:** the 12 steps of the [end-to-end test](e2e/build1) pass on Debian 13 (arm64). What it lacks is in [`CUT1.md`](CUT1.md), what we learned in [`LESSONS1.md`](LESSONS1.md). The specs say what each 8-hour build will produce. Numbers count builds of the whole system, so some are missing here.

- [`spec1.md`](spec1.md): build 1
- [`spec2.md`](spec2.md): build 2
- [`spec3.md`](spec3.md): build 3
- [`spec4.md`](spec4.md): build 4
- [`spec5.md`](spec5.md): build 5

Licence: Apache-2.0.
