# What build 1 leaves out: store, Git sync, courier, setup, command line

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
| Starting an operation of a definition, such as `rotate` of `Postgres` | section 9 has no command for it, `client::Request` has no request, and the core always sends `Subject.operation: None` |
| Several keys of one `Secret` from standard input | one key only. The core wants all keys of a `Secret` at once, so a `Secret` with several needs the terminal |
