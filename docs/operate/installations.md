# Several installations

One installation for tests, one in Berlin, one in Oslo: each works on its own, also without the others. Together they can let a new version go from one to the next, as long as it stays healthy.

> Tested with three installations on three virtual machines. GitHub was only simulated.

## What they need

A Git repository where they tell each other how things go, and `/etc/kermanich/state.yaml`. It has the same list in each installation, and is the same file on every member of one:

```yaml part
repository: ssh://git@git.example.com/state.git
key: /etc/kermanich/git/key
installations:
  test: "ssh-ed25519 AAAA…"
  berlin: "ssh-ed25519 AAAA…"
commits:
  - repository: "ssh://git@git.example.com/shop.git"
    branch: main
    key: /etc/kermanich/git/key
```

- `key` may push to that repository.
- `installations` has the content of `/var/lib/kermanich/state.key.pub` from each of them.
- `commits` names the repositories in which a new version may be written down. With `pullRequest: true` that happens only by pull request.
- Write the address of a repository in the same way everywhere.

> **List only installations that you trust.** If the one that began a run is silent for 10 minutes, any other may go on with it.

All fields: [state.yaml](../reference/settings.md#etc-kermanich-state-yaml).

## From one to the next

A [TargetSet](../reference/kinds/TargetSet.md) names the places in groups, and a [Promotion](../reference/kinds/Promotion.md) takes each new commit through them. [An example that a test uses](https://github.com/kermanich/core/tree/main/e2e/build2/repo).

`kermanich workflow` shows how far it is.
