# What build 1 leaves out

| Left out | Why, and what happens instead |
|---|---|
| `port-forward` | cut first, as planned |
| `exec` with a terminal, and input while the command runs | the request carries the input as one block. `exec -i` reads standard input to its end and then starts |
| Audit files of OpenBao on a file system of their own | setup would have to divide a disk. They start anew at 64 MiB with 8 old ones each, checked every 5 minutes, and `doctor` warns. If the disk is full, OpenBao stops answering, and running programs keep their secrets |
| Changing the seal key or the login key of the courier | setup makes each once and never replaces it |
| Backup of OpenBao and of the store | `recovery.txt` and the seal key exist, but nothing copies the data away yet |
| A new version of OpenBao by itself | a new version of kermanich brings its number and checksums. Moving data between major versions is not tested |
| Removing an installation | stop the units and delete the folders by hand. Nothing is ever deleted by `setup` |
| Setup on anything but Debian 13 | refused |
| Setup on amd64 | the checksums are in the source, but only arm64 was run |
| Several keys of one `Secret` from standard input | one key only. The core wants all keys of a `Secret` at once, so a `Secret` with several needs the terminal |
| Forgetting old versions of a `Secret` (`keepVersions`) | every version stays in OpenBao until its `Secret` is deleted |
| Shortening the audit table in the store | it grows with every change |
| `from` inside the files of a `Config` | refused in the plan |
| References to objects of another namespace | refused in the plan |
| Duplicates of objects that no longer exist | the sweep every 10 minutes looks only at objects that are there. Others need a person and the tool of the provider |
| `drop` of `Postgres` | the request waits for `Allow` and reaches the engine, which does not act on it. Taking the object out of its files drops the database |
