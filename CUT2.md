# What build 2 leaves out

| Left out | Why, and what happens instead |
|---|---|
| GitHub for real | the App, its check, its comment, the merge and the webhook run against a simulated GitHub and real Git only. No request ever went to github.com. |
| The key of the GitHub App in OpenBao | it is a file that `state.yaml` names, read for every token |
| A revert pull request after a rejection | not built. The rejection is in the store, in `status` and in `why` |
| Approval as a file in a pull request | not built. `kermanich approve --print`, `sign` and `approve --content` work without access to the core from the machine with the key |
| The key of an installation in OpenBao | it is the file `/var/lib/kermanich/state.key`, mode 0600 |
| Keys of the kind `sk-ecdsa` | refused. `sk-ed25519` and `ed25519` are read |
| Removing branches of finished runs | they stay in the state repository |
| Who may ask for a pin | `state.yaml` can demand a pull request for a repository (`pullRequest: true`), but cannot say which installation may start a promotion. The policy comes from the run, so also from an installation that was taken over |
| Limits between installations that trust each other | every key listed in `state.yaml` may take over any run. A step is still carried out only by the installation that owns the target |
