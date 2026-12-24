# Tests with an environment of their own

A test takes a whole environment: your programs with their databases, files and secrets, as they were when you captured them. Nobody else is in it. Whatever the test does to it is gone afterwards, and the next test begins with the same state.

> **Tried on a whole machine, a virtual one, on 2026-12-23:** a capture, a pool with two environments, and 200 tests, ten at a time, with `env run --connect` and with `env serve`. Some of them patched, reset, failed or were killed. None found a trace of the one before, also not after a power cut.
>
> **Not tried on a whole machine yet (planned):** the four libraries, `env run --patch`, `env take` and `env give` by hand, `env keep`, a pool on more than one machine, and jobs of CI. They run in simulation or in tests of their own.

It works only in an installation that was set up for tests:

```sh skip="needs a second installation"
sudo kermanich setup --test
```

An installation says for ever which of the two it is. In production every command on this page is refused.

## 1. Prepare a state

Run your programs in a namespace, and bring their data into the state in which every test should begin: run the migrations, load the test data. Then hold it:

```sh skip="needs an installation for tests"
kermanich env capture /test/shop --name seeded
```

All programs there stop for it, so that all disks show the same moment, and start again as soon as the copies are made. `--plan` shows first what stops. **Capture test data only.** Whoever may take an environment can read everything in it, also the secrets.

## 2. Make a pool

```yaml
kind: TestPool
name: shop
spec:
  of: /test/shop
  capture: seeded
  ready: 2
  most: 6
```

Apply it with the files of the target. Two environments are now made ahead, and never more than six. All fields: [TestPool](../reference/kinds/TestPool.md).

## 3. Test in it

Any command, in any language:

```sh skip="needs an installation for tests"
kermanich env run shop --connect Service/web -- npm test
```

The tests find the address of the service in `KERMANICH_SERVICE_WEB` and the environment in `KERMANICH_ENV`. The exit code is theirs. At the end the environment goes back, also after Ctrl-C.

To test a version that is not in Git yet, lay it over first: `--patch Service/web:image=ghcr.io/acme/web@sha256:…`. The command waits until it serves.

By hand it is the same in steps: `kermanich env take shop`, `kermanich env give`. In between, `logs`, `exec`, `connect` and `patch` work there as everywhere, with `--namespace` and the name that `take` has printed.

## In the code of a test

The libraries take an environment for each test, or for each file of tests. All four have the same calls.

Node and TypeScript:

```text
import { take } from "@kermanich/env";

await using env = await take("shop");
await env.patch({ "Service/web": { "env.MODE": "test" } });
const web = await env.address("Service/web"); // 127.0.0.1:50123
const password = await env.secret("Secret/db", "password");
```

Go:

```text
e, err := env.Take(ctx, "shop", env.Options{})
if err != nil {
	t.Fatal(err)
}
defer e.Give()
web, err := e.Address(ctx, "Service/web", 0)
```

Java:

```text
try (Env env = Env.take("shop")) {
  InetSocketAddress web = env.address("Service/web");
}
```

Rust:

```text
let env = kermanich_env::take("shop")?;
let web = env.address("Service/web")?;
```

- **Between two tests of one file:** `reset()`. It brings back disks, files and patches.
- **Between files:** give it back and take another one, because the pool prepares the next one meanwhile.
- **When a test fails:** `logs("Service/web")` for the report. To look at it in peace, an operator takes it out of the pool: `kermanich env keep /test/shop-3 --why "bug 812"`. It takes its room until `kermanich env drop /test/shop-3` and a signature. `kermanich env list` shows who keeps which one, and how large it is.
- **When the test process dies**, its environments go back at once. When `kermanich` dies with it, or the computer is lost, they go back after 10 minutes: nobody renews them any more. Until then they count as taken. One that you took by hand with `env take` lasts an hour, unless you say another time.

The libraries are in the repository `sdk`, folder `env`. They need the program `kermanich`, and use the installation that it is signed in to. For another language: [what they say to it](../reference/env-serve.md).

## Who may

The role `tester`, in the namespace of the pool. It takes environments, and may do everything in its own as long as it has it. Outside it only looks.

```sh skip="needs an installation for tests"
kermanich role grant ann tester --namespace /test
```

Jobs of CI: [Tests in an environment of their own](ci.md#tests-in-an-environment-of-their-own).

## What is different in an environment

- **Schedules are off.** Start a job yourself: `kermanich run`.
- **Alerts are off.** A test may break what it holds, and nobody is called.
- **All environments of a pool have the same secrets.** A test that changes a password at somebody else's service changes it for all of them.
- **Public names:** a `Route` needs `hosts` in the pool.
- Cloud resources and `Postgres` of the class `production` cannot be captured. Leave them out with `--without`.

## If none is free

`kermanich env list` shows who has which one and until when, and why a pool makes none. Whoever has the fewest is next. All jobs of one rule for CI count as one, so a large build does not shut out a person.

If the machine has no room for one more, `env list` says so. Then one of these helps: a larger disk for volumes, a captured state with smaller disks, or an old environment that somebody keeps and nobody needs.

## How many fit

The disks of all environments lie on the machine that has the capture, and the programs that use them run there too. Count disk and memory before you set `most`.

**Disk.** Each environment takes three times 10 % of every captured disk, but at least three times 1 GiB, or three times the disk if that is smaller: what it begins with, what it writes, and a second copy for its reset. All other volumes on that machine count in full, also those of the programs that you captured, and so does the capture. An example with 38 GiB for volumes, and a database of 1 GiB and files of 10 GiB:

| | GiB |
|---|---|
| The volumes of the programs that were captured | 11 |
| The capture | 11 |
| Each environment: two disks, 3 GiB for each | 6 |
| Left for environments: 38 - 22 = 16 | **2 environments** |

**Memory.** An environment runs all programs of the capture, also while it waits for somebody. So each one takes the memory that all of them ask for under `resources`. The pool does not look at that: if the memory is missing, the programs do not start, the environment never gets ready, and after three in a row the pool stops and says so.

**Fewer environments than tests at once means waiting.** In our runs with the example above ten tests at a time shared the two environments. We did that three times with 200 tests, and each time it took 36 to 42 minutes. Half of the tests waited less than two minutes, and the longest wait was a little over three. Half of the resets took less than 17 seconds. The slowest took 133 seconds in the first run, and 49 in the other two. After a power cut the environments came back after 9 to 10 minutes, because those who had them were gone.
