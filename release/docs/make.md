# Make a release

For whoever holds the key of kermanich: the steps from a finished tree to programs that others can install.

The scripts are in `core/release`, and each says what it does at its head. The six repositories lie side by side.

## Once, before the first one

1. Make the three keys, as `spec12-release.md`, section 4, says, and put the two public ones into `core/release/keys`.
2. Make the empty repositories `get`, `action`, `homebrew-tap` and `example` in the organisation. Fill three of them with what `core/release/repositories.sh new` writes. For `get`, switch on GitHub Pages with "GitHub Actions" as its source.
3. In the settings of `core`, switch on immutable releases. Nobody can change a file of a release then, not even you.

## Each release

1. **Number.** Raise it in `sdk/crates/proto/src/version.rs`, in one place. Merge everything, and wait until all tests are green.
2. **Tag.** Sign `v0.3.1` in all six repositories and push the tags, `core` last. The workflow `release` in `core` builds, tests and makes a draft. It publishes nothing.
3. **Second build.** On another machine: `core/release/schemas.sh types.zip`, `TYPES=types.zip core/release/build.sh 0.3.1 built` and `core/release/assemble.sh 0.3.1 built others mine`.
4. **Docs.** Publish the pages of this version. The next step stops without them.
5. **Sign.** `core/release/sign.sh <draft> mine release-key.pub`. It compares both builds, checks the tags and the attestations, looks for test keys in the programs and shows the list. Then your key asks you.
6. **Publish.** `core/release/publish.sh <draft>`. From here on the files cannot be changed.
7. **Tell everybody.** `core/release/index.sh ../get release-key.pub --add 0.3.1`, and for Debian and Homebrew `apt.sh` and `brew.sh`. Commit and push those repositories. Now installers and `kermanich upgrade` see it.

## Take one back

Files stay, because somebody may need them. The list says that nobody should take them:

```sh skip="needs the key of a release"
core/release/index.sh ../get release-key.pub --withdraw 0.3.1 --use 0.3.2 --why "it loses logs"
```

## Every 120 days

The lists run out, so that nobody can show an old one forever. Without a new release, sign them again:

```sh skip="needs the key of a release"
core/release/index.sh ../get release-key.pub
```

A workflow in `kermanich/get` fails in time before that.

## The key is lost, or somebody else has it

The spare key ends it: `core/release/index.sh ../get spare-key.pub --end SHA256:<the main key>`. Installed programs believe that, and take only what the spare key has signed. Then make a release with a new pair of keys.
