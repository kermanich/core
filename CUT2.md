# What build 2 leaves out

| Left out | Why, and what happens instead |
|---|---|
| The GitHub App inside the core | `crates/github` has the client, the texts, the webhook door and a simulated GitHub, all tested. Nothing in the core calls it yet: no plans on pull requests, no check, no comment |
| A revert pull request after a rejection | needs the line above. The rejection is in the store, in `status` and in `why` |
| Approval as a file in a pull request | needs the same. `kermanich approve --print`, `sign` and `approve --content` work without access to the core from the machine with the key |
| The key of an installation in OpenBao | it is the file `/var/lib/kermanich/state.key`, mode 0600 |
| The same key on all members of one installation | each member makes its own. Copy the file to the others, or the next leader signs with a key that nobody lists |
| Keys of the kind `sk-ecdsa` | refused. `sk-ed25519` and `ed25519` are read |
| Removing branches of finished runs | they stay in the state repository |
| Limits between installations that trust each other | every key listed in `state.yaml` may take over any run. A step is still carried out only by the installation that owns the target |
