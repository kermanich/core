# Spec 12: releases, installation, and CI for users

**Status:** being built, 2026-12-22. "As built" at the end says what is done and what is not.

A person installs kermanich with one command and can check who made it. A project runs `check` and `plan` in its CI without a stored key. Upgrades themselves are in [`spec4.md`](spec4.md), section 14.

## 1. One version

- One version for all repositories, such as `0.3.0`. It stands in one place, `sdk/crates/proto/src/version.rs`.
- The middle number is the **release** of section 14 of spec 4: neighbours work together. The last number is for repairs. A repair changes no message and no format, and any repair of 0.3 works with any of 0.2 and 0.4.
- A build that is no release says `0.3.0-dev`. Only `release/build.sh` makes one that does not.
- `kermanich_proto::version::docs("alerts/disk-full")` gives the address of the docs for this program: `https://kermanich.github.io/docs/0.3/…`, and `…/docs/next/…` for a build that is no release. All repairs of 0.3 share one set of pages.
- 0.x means early: marked so on GitHub and in the installer. Formats can still change, with an upgrade path from the release before.
- All six repositories get the tag `v0.3.0`, signed. A release names the commit of each, because they build against each other as neighbouring folders.

## 2. What is in a release

| File | For | Content |
|---|---|---|
| `kermanich-<v>-linux-{amd64,arm64}.tar.gz` | servers with Debian 13 | all programs, `manifest.json`, OpenBao, GoBGP and restic as their makers published them (restic unpacked). Also the broker and the engine for AWS and `aws.types`, all three or none. `setup` installs them, and they are off until an account is connected. And `images.tar`, below |
| `kermanich-cli-<v>-linux-{amd64,arm64}.tar.gz` | any Linux, CI, containers | `kermanich`, linked statically |
| `kermanich-cli-<v>-macos-{arm64,amd64}.tar.gz` | Macs | `kermanich` |
| `kermanich-<v>.spdx.json` | everybody | list of parts (SBOM): each crate with version, checksum, licence and where it came from |
| `kermanich-<v>-licences.txt` | everybody | the licence texts and notices of all parts. Also in every archive |
| `openbao-<v>-source.tar.gz` | whoever wants the source of OpenBao (MPL-2.0) | unmodified |
| `release.txt`, `release.txt.sig` | the check | below |

`release.txt` names the version, the commit of each repository, the compiler, and name, size and SHA-256 of every other file, one on each line. **This is the only file that is signed.** Whoever trusts it can check all others. It is plain lines, so that the installer, a shell script, reads the same file as the programs. A line that is not known makes the whole file bad.

**One line names something that is not ours to give out:** `proxy docker.io/envoyproxy/envoy@sha256:…`, the image that the agents of this release use for a `Route`. `assemble.py` takes it from the agents themselves, and stops if they do not name exactly one.

**`images.tar`** holds the image that `kermanich init` names, `ghcr.io/kermanich/hello`, for the processor of the archive: one static program (`postgres/src/bin/kermanich-hello.rs`) and the licences, nothing else. It answers with its name, its copy, its version and the request, never with its environment, and counts its visits in a database or on a volume if it has one. So a new project needs no registry of others, and works without the internet. The agent looks for every part of an image in this file first, by its digest, and asks the registry for what is missing. It checks the digest here too: a damaged file is as if it were not there. Both processors have one name, the digest of the index, and the index in each archive is the same; the image of the other processor is named in it and is not there. `compile.sh` makes the image first and builds `kermanich` with its name, and `assemble.py` stops if a program names another one. The image at ghcr.io is (planned) for the first release.

**From source, before there is a release:** `release/build.sh --here tree <folder>` builds everything for a server on one Linux machine, for its own processor, with the image and its name. The README has the four commands, and `e2e/source/run.sh` runs them as they stand there. A `kermanich` without a built-in name looks into `images.tar` beside itself and in `/usr/local/lib/kermanich`. If it finds none, `init` writes zeros in place of the digest and says how to get one. `check` and `apply` refuse the zeros, so nobody waits for a copy that cannot start.

**Debian packages** are only in the apt repository, not in this list: `kermanich-cli` for Debian and Ubuntu, and `kermanich-server` for Debian 13. apt checks them with its own key.

`kermanich-server` only puts the archive, `release.txt` and its signature into `/usr/lib/kermanich/release`. It never replaces a running program: `apt upgrade` on all machines at once would go around the order and the health checks of `kermanich upgrade`.

## 3. The same build twice

- `release/build.sh` makes everything, on a person's Linux machine and in GitHub Actions. Same container by digest, same compiler, `--locked`, fixed paths and times, sorted archives without names of users. All that is pinned stands in one file, `release/toolchain`.
- CI builds. A second machine, which is not GitHub, builds the same tag again. `release/sign.sh` compares both and stops if one byte differs. So one broken build machine is noticed before anything is signed.
- The Mac program links Apple's Virtualization framework for `kermanich dev`, so it is built with the SDK of macOS 14 or newer (the release uses the runner `macos-15`).
- macOS programs are compared in the same way, on a Mac with the same Xcode tools. If those differ, the script says so and names the versions.

| What decides the bytes | How it is fixed |
|---|---|
| Rust | `release/toolchain`, 1.100.1. `compile.sh` compares `rustc --version` and stops. No `rust-toolchain.toml` in the repositories: it would make `rustup` download on every computer that only wants to work on the code |
| C compiler, linker, glibc, musl | one container image for amd64, named by digest. It builds for both processors: for arm64 with Debian's `gcc-aarch64-linux-gnu`, taken from `snapshot.debian.org` of one day that stands in `toolchain`. So any amd64 machine can make the second build of everything. **On macOS there is none:** Xcode's linker counts, so both Macs need the same Xcode. `release.txt` names only Rust, so `build.sh` writes the versions of the tools next to its results |
| The image `hello` | `postgres/src/image.rs` writes the layer itself, with sorted files, owner 0 and time 0. The program for a Mac names it too and cannot make it, so CI builds Linux first and gives the digest on as `HELLO` |
| Crates | `Cargo.lock` with `--locked`, checksums included |
| `aws.types` | made from the descriptions that the AWS CDK keeps in its repository (Apache-2.0), at the commit in `toolchain`. AWS itself only offers those of today. `schemas.sh` gets them: git checks the commit, and the commit names the SHA-256 of each file. The package carries the day of the release |
| Paths | sources always in `/var/tmp/kermanich-build`, and names of folders are cut out of the programs |
| Time | the day of the newest commit |
| Order and owners in archives, compression | `assemble.py`, run in the container too, because another zlib packs differently |

**What is shown and what is not.** Built twice from nothing on arm64 Linux with all paths emptied between: 12 of 12 files equal. The two programs for macOS (arm64, amd64), built twice on one Mac with the compiled files deleted between: equal. Two different Macs have not been compared. The archives of these programs, packed twice: 8 of 8 files equal, with stand-ins for OpenBao and GoBGP. In the container on amd64, built twice for amd64 and arm64 with everything emptied between (2026-12-22, state of 11:50, one machine): all 24 programs equal, in 1121 and 1330 seconds with other work beside them. The whole release of the published state of 2026-12-24 (core `100f41d`), built the same way for both processors, with test keys: all 9 files equal, in 960 and 875 seconds. Not in it: the programs for macOS and the image of PostgreSQL. A second, different machine has not built them yet; the build on GitHub will be the first. Programs for arm64 are started on an arm64 machine by `release/starts.sh`, because the machine that builds them cannot. `release/check-keys.py` stops a release that holds the test key, or that says `-dev`.

**Nothing for tests goes out.** Before the signature `check-keys.py` opens every archive and every image in it. Each file has to be on a list. No program of ours may name a source file of a simulator, an example or a test: Rust writes these names into a program for the case that it panics, so a simulator shows also when a wrong `features` in a `Cargo.toml` has put it into one of our programs. A test looks for modules behind such a feature that the check would not find.

**Order of a release.** Each step looks whether the one before is done, and stops otherwise.
1. `release/check.sh`: versions agree, tests and `compat/run.sh` have passed, all six repositories are clean.
2. Tags in all six repositories. CI builds, and puts a draft on GitHub that only we see.
3. The docs `docs/0.3/` are published. **`release/check-docs.sh` asks for every page that a program links to**, taken from the sources of the tag, and stops if one is missing. So no published program leads to an empty page.
4. `release/sign.sh`: second build, comparison, attestations, the check of the docs again, signature.
5. The draft becomes public. Then the index, apt and Homebrew name it.

## 4. Signing

**Decided on 2026-12-22:** the owner signs `release.txt` with an Ed25519 SSH key that lives in their key tool. Each signature is one approval on their phone, given after two separate builds came out equal byte for byte. CI never has the key. CI adds GitHub's attestation as a second, independent proof.

**The build of a release begins with nothing of an earlier one** but the downloaded sources of others, which Cargo checks by their checksums. Cargo decides by times, and the files of a tag have the time of its commit: with an older `target` it took old libraries for new ones on 2026-12-22 and said nothing. Two equal builds are no protection if both have the same `target`. `test_no_build_takes_old_code_for_new` changes one line, keeps the time, and wants another program.

| | Owner's key, asked on the phone | Sigstore without keys | GitHub attestations | GPG key in CI |
|---|---|---|---|---|
| Who can make a good signature | the owner, with the phone | whoever can run the release workflow | whoever can run the release workflow | whoever can read CI's secrets |
| A stolen GitHub account, or a bad action in the workflow | cannot sign | signs | signs | signs |
| Says from which commit it was built | no, only through `release.txt` | yes | yes | no |
| Check without internet | yes, 32 bytes in the program | needs a bundle and a trust root that changes | the same | yes |
| Program needed for the check | none: `kermanich` has it, others use `ssh-keygen` | `cosign` | `gh` | `gpg` |
| Lost or stolen key | spare key, below | nothing to lose | nothing to lose | new key everywhere |

- An attestation says "this workflow built it from this commit". It does not say "the owner wants people to run it". We need both, so `sign.sh` checks the attestations first, and the owner signs after that.
- **Two keys are trusted from the first release on:** the main one, and a spare one that the owner keeps offline. The spare can end the main one, never the other way round. Without it, a lost key means that nobody can upgrade safely.
- The format is `SSHSIG`, as for approvals: `kermanich_sign::verify` reads it already, and so does `ssh-keygen -Y verify` on every Mac and Debian. The signature names its purpose (`release@kermanich`, `index@kermanich`), so that one is never taken for the other, or for a signed commit.
- apt reads only OpenPGP. Its key is another one, in the same tool, asked for in the same way. Its public half, `kermanich-apt.gpg`, is a file of each release, so trust still begins at one place.

### The three keys, step by step

Made shortly before the first release, by the owner, on their own computer. Nothing here is made by a script or by CI. `kermanich` below is only a name for the key.

**1. The main key.** It lives in the owner's key tool, which serves it through the SSH agent and asks the phone.
1. Make an Ed25519 SSH key in the tool, for releases alone, not the one for commits or logins. Let it ask at each use, not once for a session.
2. Save the public line as `release-main.pub`. Note its fingerprint on paper: `ssh-keygen -l -f release-main.pub`.
3. Try it: `echo test > t; ssh-keygen -Y sign -f release-main.pub -n test t`. The phone has to ask. Delete `t` and `t.sig`.

**2. The spare key.** It is used perhaps never, and has to work in ten years.
1. Take a computer that can stay without a network from now until step 5, such as one started from a Debian live stick. Two new USB sticks.
2. `ssh-keygen -t ed25519 -a 200 -C kermanich-spare -f release-spare`. Give it a long passphrase, six random words or more.
3. Copy `release-spare` and `release-spare.pub` to both sticks. Read both back: `ssh-keygen -y -f /media/…/release-spare` has to print the public line.
4. Print `release-spare` on paper too, or write it down: it is 8 lines. Sticks forget after some years.
5. Shut the computer down. Carry only `release-spare.pub` to the usual computer.
6. Keep the two sticks in two buildings, and the passphrase in a third place, not with either stick. The key never goes into the key tool: whatever breaks that tool must not break both.
7. Once a year: does a stick still read, and does the passphrase still open it?

**3. The key for apt.** An OpenPGP key that can only sign, in the same key tool or in a hardware token.
1. `gpg --quick-generate-key "kermanich packages" ed25519 sign 3y`, or what the tool offers for this.
2. `gpg --export <fingerprint> > core/release/apt.gpg`.
3. Make the certificate that ends it, `gpg --gen-revoke <fingerprint>`, and put it on the two sticks.

**Then, for all three:** write the two public lines into `core/release/keys` as `main ssh-ed25519 …` and `spare ssh-ed25519 …`, compare the fingerprints with the paper, commit both files with a signature. A build of a release stops when a main or a spare key is missing, and when a key for tests is in it.

| What happened | What to do |
|---|---|
| Main key lost: phone gone, tool broken | Nobody else has it, so there is no hurry. Make a new main key. Get the spare one: `release/index.sh ../../get release-spare.pub --end <fingerprint of the old one>`. Write the new key into `keys`. The next release is signed by the **spare** key, because programs that are out there know only the old two. From that release on the new main key counts |
| Main key stolen, or used without you | The same, at once, and first the index. Then compare every release on GitHub with the tag it names, take back what you did not sign (`index.sh … --withdraw`), and say publicly which fingerprint ended and when. Whoever has a newer index refuses the old key from then on; a machine that never looks does not know it: say so too |
| Spare key lost, or a stick is missing | Make a new one as above, put it into `keys`, and release. The main key signs that release. Until everybody has it, the old spare one still counts in old programs: if it may be in foreign hands and not only lost, say so publicly |
| Both lost or stolen | There is no way to tell old programs about it. New keys, a new release, and everybody has to fetch the installer again and compare the fingerprint with what we publish on several places |
| Key for apt lost or stolen | Publish its revocation, make a new one, put it into `apt.gpg`, and release. Users have to fetch `kermanich-apt.gpg` again. Programs installed through apt still check `release.txt` with the two other keys, so `setup` and `upgrade` are not in danger |

## 5. Which version is the newest

`index.txt` at `https://kermanich.github.io/get/`, signed like a release: a number that only rises, the newest version, versions that were taken back, ended keys, and until when it holds (120 days).

| Attack | What stops it |
|---|---|
| Another program under a right name | checksum in the signed `release.txt` |
| An old, signed release offered as the new one | the version inside `release.txt` is not the one that was asked for |
| An old, signed index | its number is lower than the one seen here before. On a new machine: it has run out |
| A signature made for something else | the purpose in it |
| A download that breaks off, or never ends | size and checksum. Nothing is unpacked before |
| A stolen main key | the spare key ends it. The index stays refused until then on machines that have seen a higher number |

A machine that has run out of a good index does not stop working. It only does not choose a version by itself: name it with `--version`.

## 6. Taking a release back

1. `release/index.sh ../../get release-key.pub --withdraw 0.3.1 --use 0.3.2 --why "…"` puts it into the index. The owner signs.
2. From then on the installer, `setup` and `upgrade` refuse it and say why. Homebrew and apt go back to the one named.
3. Installations that have it: `kermanich upgrade back`, or forward to the next. `kermanich upgrade --check` tells.
4. Files are never replaced or deleted. GitHub's immutable releases are on, so nobody else can do it either. A version number is used once.

kermanich asks nobody by itself whether there is a new version. A person or their timer runs `kermanich upgrade --check`.

## 7. Installing

| | Command |
|---|---|
| Laptop | `curl -fsSL https://kermanich.github.io/get/install.sh \| sh`, or `brew install kermanich/tap/kermanich`, or apt |
| Server | `curl -fsSL https://kermanich.github.io/get/install.sh \| sudo sh -s -- --server --installation prod` |
| Read it first | `curl -fsSLO …/install.sh`, `less install.sh`, `sh install.sh --plan` |
| Take it away | `sh install.sh --remove`. Never touches data of a server |

- The script is one function that runs at its last line, so a cut download does nothing.
- It needs `curl` or `wget`, and `ssh-keygen` for the signature. If that is missing, it stops and says what to install. There is no switch to go on without.
- `kermanich setup` without `--from` gets the release of its own version. `kermanich upgrade` without `--from` gets the newest one that may follow. Both check the signature. With `--from` they check it too: `release.txt` and its signature lie in the archive.
- A folder that a person built is not signed. It needs `--unsigned`, and the answer is written to the log of the installation.

**Taking it off again.** `kermanich uninstall`, as root on the machine. It first shows what it will remove and what it leaves. `--plan` ends there. Then a person types the name of the machine.

| It finds | What it does |
|---|---|
| Other cores know this machine as a node or a member | refuses, and names the commands: `node drain`, `member retire`, `node remove`. The agent asks the other cores with the key of the machine, and the core that leads answers. Old data of a core that does not lead is no answer |
| No other core answers | refuses. Silence is no permission. `--last-machine` is the statement of a person that there is no other machine. It does not help when a core says that there is one |
| Volumes in our pool, also ones that the store does not know, or a pool that cannot be read | refuses, and lists them. They go the usual way: out of Git, with a signature. On the last machine the signature for `--with-store` names each of them |
| It is the last machine: the store, the secrets and their keys are here | removes the programs, **and leaves store, OpenBao and keys where they are**. `--with-store` removes these too. It needs the signature of an approver for `/` over the installation, the machine, the revision of the store and the last backup, not older than an hour |
| Debian packages, and settings of the kernel | stay. It says so |
| Units, programs, network rules and links, control groups, folders in `/run`, and users to whom no file belongs | removed. Then it looks again, and names what is still there |

It can be cut off and repeated: before the first step it writes down what was allowed, because afterwards no core can be asked. `setup` refuses until it has ended. What it did stands in `/var/log/kermanich-uninstall.log`. If the store was left, `setup` goes on with the same installation.

`sh install.sh --remove` takes a laptop's command line off, and leaves the key in `~/.config/kermanich`, with the command that deletes it. On a server it stops and names `kermanich uninstall`.

**Without internet.** `kermanich release get 0.3.0 --for linux-arm64 --to <folder>` on any computer checks and stores everything, OpenBao, GoBGP and restic included. It also fetches the image of the proxy into `proxy-linux-<cpu>.tar`, an OCI layout that the agent reads as it reads `images.tar`.

- **We do not pass that image on** (agreed on 2026-12-22). It has packages of Debian inside, and Envoy has many libraries built in, each with its own licence. So it goes from its makers to the computer of the user.
- **Nobody in between can change it:** the signed `release.txt` has the digest of the index, that one names the manifests, they name every other part, and each is compared when it is fetched, when `setup` or `upgrade` takes it, and when the agent unpacks it. So `--registry`, for a mirror, may be anybody, also without TLS. One that wants a login is (planned).
- **Docker Hub limits what one address may fetch.** Then the command ends with 1 and says that the folder has everything else. The parts that came stay in `proxy.part`, and the next try goes on with them.
- *Prior art:* k3s v1.37.4 gives out all its images as a file beside the release (`scripts/airgap/image-list.txt`, `k3s-airgap-images-<cpu>.tar`). We do not. The way to talk to a registry is the one of the OCI distribution specification, with the tickets of Docker's token authentication.

`--debian` for the Debian packages that `setup` needs is (planned): until then they come from a mirror in that network. Carry it over, then `./kermanich setup --from <folder>`.

**The test** of this section is `e2e/release/run.sh <work folder>`: it puts this tree into repositories of its own, with keys made for the test, a commit and a tag for each of two versions, builds both the way of a real release, and installs, upgrades, refuses and uninstalls on two virtual machines. With `BUILT=<folder of an earlier run>` it builds nothing and begins with the machines. One BAD does not end it: only what needs that step is left out, and what the machine said then is kept in `<work folder>/failed`. `TRY=1` builds faster, for one processor and with what an earlier build has left, to see whether a repair helps. `assemble.sh` takes such a build only with `TRY=1`, so it cannot become a release. `core/release/test-installer.sh` tries the installer alone, in a second.

## 8. CI for users

| Step | GitHub | GitLab | Needs a server |
|---|---|---|---|
| `check` | action | template | no |
| `plan` on a request | the App of the installation, or the action | template | yes |
| required check | check `kermanich` | status of the pipeline | |
| apply | merge. The installation reads Git itself | the same | |
| dev to production | `Promotion` | the same | yes |

**CI does not deploy.** The installation pulls from Git, as Argo CD and Flux do. So CI never needs a right to change anything, and the login below can only ever read and plan.

### Login without a stored key

`kermanich ci allow` on the installation says who may come:

```sh
kermanich ci allow shop --github acme/shop --event pull_request --branch main --namespace /shop
kermanich ci allow shop --gitlab https://gitlab.com --project acme/shop --event merge_request_event --namespace /shop
```

- The job gets a token from GitHub or GitLab that says where it runs. `kermanich ci login` makes a key that lives as long as the job, and shows the token with the key over TLS. The core checks signature, issuer, audience, times, and that the token is used once. Then the key opens what the rule says, for 15 minutes.
- **Repositories are kept by their number.** A name can be given up and taken by somebody else. `ci allow` asks for the number once.
- **GitHub:** the token is made for one key. Whoever steals it from a log has no use for it. **GitLab** writes the token before the job begins, so it cannot name the key. It is good for one use.
- Every condition of a rule has to be met. A rule without a branch, environment or event is refused. There are no patterns.
- At most 50 jobs of one rule at a time. `ci forget`, or a changed rule, ends the jobs that are in.

### What a planner may do

The role `planner` is the lowest: it gets the plan of files that it sends, for its namespaces. It sees no secrets, no logs, no list of objects, no `exec`, and cannot apply, answer or approve. A person's key can have it too, for a CI system without such tokens.

### Pull requests from strangers, and other attacks

| Attack | What stops it | Test |
|---|---|---|
| A fork has files planned against the real installation | GitHub gives such a job no token. The core refuses another repository, because the token names it | `strangers_and_other_jobs_stay_out`, action test "fork" |
| It changes the workflow so that it prints secrets | there are none in CI | |
| `pull_request_target`, `workflow_run`, `issue_comment`, which run with rights | no rule can name them, and the action stops there | `rules_that_let_in_too_much_are_refused`, action test |
| Names appear in a plan of a public repository | the action prints only counts there | action test |
| Files written so that the plan becomes a command, a link or a mention in the comment | everything is escaped | tests of `plan` |
| A repository is renamed, and somebody else takes the name | the number counts | `strangers_and_other_jobs_stay_out` |
| A branch called like `main`, or a tag | the full reference is compared, and for GitLab also `ref_protected` | the same |
| A token used a second time, or for another key | kept until it has run out; the key is in the audience | `a_token_is_good_for_one_job` |
| The rule changes while a job signs in | it is read again when the job is let in | `a_rule_that_changes_meanwhile_counts` |
| A job tries to apply, to list or to give itself a role | the role `planner` | `a_job_signs_in_and_plans_over_the_network` |
| Somebody may push a branch, but not merge | can plan in the namespaces of the rule, and so learn what is there. Written in the guide: give a rule few namespaces | |
| Private repository with the setting "Send write tokens to workflows from pull requests" | **nothing on our side**: the token of a fork looks like any other. The guide says to leave it off | |

## 9. Prior art read

| Source | Take | Different here |
|---|---|---|
| OpenTofu `923192f45336`: `release/.goreleaser.yaml:126-140`, `.github/workflows/release.yml`; installer `3d354dfa62d9`: `static/install-opentofu.sh` | one list of checksums, two kinds of proof, an environment that a person has to approve, SBOM | their GPG key is a secret of that environment. The installer can skip the check |
| k3s `cff990fc3923`: `install.sh:466-572` | one command, the checksum before anything is moved, a folder for machines without internet, channels | sums come from where the programs come from, so they prove nothing about the maker |
| k3s `cff990fc3923`: `pkg/agent/containerd/containerd.go` (`PreloadImages`) | images for machines without internet lie as a file beside the installation, and the runtime does not ask the registry | they are taken into containerd's store at every start of the agent. Here nothing is copied: the file is one more place where a blob can be found, and it is replaced and rolled back with the programs |
| Talos `f8e385e4d34a`: `.github/workflows/ci.yaml:6213-6312` | each file signed without a key, SBOM for each processor | whoever controls the workflow can sign |
| rustup `8a5817139a43`: `rustup-init.sh`, `src/dist/download.rs:114-190` | a cut script does nothing, a download goes on where it stopped, checksum while reading | no signature is checked at all |
| The Update Framework, specification 1.0 | rising numbers, an end date, several keys, purposes | four roles and many files became one index and one release file: there is one signer |
| GitHub docs, read 2026-12-22: immutable releases, artifact attestations, OIDC claims | files and tags cannot change; numbers of repository and owner as claims | `sub` has a new form since 2026-07-15, so we read the single claims and not `sub` |
| k3s `cff990fc3923`: `install.sh:906-1010`; Kubernetes `v1.33.0`: `cmd/kubeadm/app/cmd/phases/reset/`, `cmd/reset.go:50` | taking everything off with one command, stopping before removing, unmounting before deleting | both delete data without a question, and `kubeadm reset` goes on when the others could not be told. Here the others are asked first, and data needs a signature |
| Atlantis `4e77777115c1`: `runatlantis.io/docs/security.md` | forks are off, a list of repositories, signed webhooks | a plan there runs code of the pull request with the rights of the server. Here a plan runs no foreign code |
| Terraform Enterprise, public docs only | a plan for a request that can never be applied | |
| Argo CD `2ddd68c9065d`, Flux `9cc17d933961` | the cluster pulls, CI has no rights there | they show no plan for a pull request |
