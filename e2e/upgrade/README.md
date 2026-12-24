# Upgrade from an older version

## Before each push: from the published version

```
./published.sh <folder with the Linux programs and kerm-e2e> <folder with the published programs and dist/>
```

Four virtual machines, three of them members, and nothing is cut off. It ends with 0 only if every step was good.

- The core leads on another machine than OpenBao. The same command goes forward, back and forward again.
- All machines lose their power at once, and the upgrade begins as soon as they answer. It may wait, or say that it cannot begin yet. It may never stop half way.
- A generated secret keeps its value, which a program shows, and an encrypted volume stays the same one. New ones get ready within a minute.
- **It expects that a new secret hangs with the older programs.** That was so before the push of 23 December 2026. With newer ones this step says so and goes on.

With `TESTS=1` before the command the installation is one for tests. Then a `kermanich patch` is made with the published programs, and it has to hold after the upgrade, after the way back, and before and after `upgrade finish`. Each time a second patch is made and taken back.

- **What runs goes on** (`goes-on.sh`). The published version makes a plain service, a `StatefulService` with a volume, an `Entry` and, with `DATABASE`, two databases with a thousand rows: one of the class `dev` and one of the class `production`. After the upgrade, after the way back, after the second upgrade and after `upgrade finish` the same copies have to run, with the same ID, and no container may have begun later. Every row and the file on the volume have to be there. The published engine cannot give orders to a production database on another machine, so the test carries them for it, and only for it, from before the database is made (`orders_way`): after each upgrade the engine has to reach the database by itself. An engine looks at a settled object every five minutes, so the test waits longer than that. It ran through to the end on 23 December 2026. The step with the file on the volume was wrong then and has been repaired since.

`DATABASE` is a folder with four things. No step takes anything from the internet for them:

| | |
|---|---|
| `images.tar` | the image that `kermanich-postgres-image` of the older version makes, and the manifests and the configuration of its base, as an OCI layout |
| `image` | its name with the digest |
| `blobs/` | the layers of the base, as the registry has them |
| `layers` | one line for each layer: its name in `blobs`, and the SHA-256 without compression |

**Not shown:** more than three members, and an OpenBao that is cut off during the upgrade. The published engine makes a database of the class `production` only with a variable for tests, so nobody can have one from it on an ordinary way.

## Backups where OpenBao is cut off

`PLAIN=1 STANDBY=2 ./run.sh <the same two folders>`: both versions make backups on a member whose OpenBao has no contact, or gets none from outside. Then two of them are restored on new machines.

## With the common root of all machines

This part needs a release that has `kermanich authority`. `run.sh` does on four virtual machines what [the guide](../../docs/operate/upgrade.md) tells a person. Three are members, and one only runs programs.

- The older version runs, with a page that callers open on every machine and trust by the root of that machine.
- `doctor` of the new version and the plan say what becomes of these roots, before anything changes.
- With one of three members off the upgrade does not begin.
- Without a place for backups it does not begin either, and changes nothing.
- The upgrade, with the fourth machine off. Then the way back, and forward again. Callers on the three members open the page all the time, and none of them may see a certificate that they do not trust.
- The fourth machine comes back with its older agent, and the same command brings the new version to it.
- Until `kermanich upgrade finish` there is no common root, and `kermanich authority` says so. After it a person installs that root and says `kermanich authority use 1`. Then one root is enough for all machines.
- A certificate from a simulated public authority (`crates/acme/examples/acme-sim.rs`), which asks port 80 through the proxy of another machine.

```
./run.sh <folder with the Linux programs, kerm-e2e and acme-sim> <folder with the older programs and dist/>
```

`kerm-e2e` comes from `../build4/build.sh`, and `acme-sim` from `cargo build --release -p kermanich-acme --example acme-sim --features sim`. `dist/` is `node/dist` of the older source: the guide of that version installs the units on the fourth machine by hand.

**Not shown:** a real public authority, a store that grows to another format, an older member that leads for longer than the way back takes, and machines with another processor.
