# kermanich/action

Checks files for [kermanich](https://github.com/kermanich/core) on every pull request, and shows what they would change. It never applies anything: the installation does that itself after the merge.

Only the check, without a server:

```yaml
on: pull_request
permissions: {}
jobs:
  kermanich:
    runs-on: ubuntu-24.04
    permissions:
      contents: read
    steps:
      - uses: actions/checkout@v7
      - uses: kermanich/action@v0
        with:
          targets: targets/*
```

With the plan: `kermanich ci allow shop --github acme/shop --event pull_request --namespace /shop` on the installation prints the file to use. There is no secret in it.

- **Pull requests from forks** are checked and never planned.
- **Public repositories** show kinds and numbers only. `names: always` shows names too.
- **As a required check:** in the settings of the branch, require the job by its name (`kermanich` above).
- **Your own runners** need `bash`, `curl`, `ssh-keygen` and, for the comment, `gh`. Without internet: `mirror:`.
- **No cache:** the action downloads one file for each job and checks its signature. A cache would be one more place where somebody can change it.
- `uses: kermanich/action@<commit>` instead of `@v0` takes exactly one version of the action. It also fixes the keys that may sign a release.

`install.sh` here is a copy from `kermanich/get`, and `run.sh` is what the action does.
