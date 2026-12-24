# Write and check files on your computer

The command `kermanich` needs no installation to begin a project, to find mistakes and to help you while you type.

You need only this one program, on Linux or macOS: [Get the programs](../operate/get.md).

## Begin

```sh m1
cd /root
kermanich init shop --starter service --name shop --host shop.example.com --installation home
```

```out
Written:
  shop/targets/home/route.yaml
  shop/targets/home/shop.yaml
  shop/targets/home/target.yaml
…
```

There are three starters: `service`, `database` and `aws`. Without options it asks you what it needs to know. It never writes over a file that is there.

## Check

```sh m1
cd /root/shop
kermanich check
```

```out
No mistakes in 2 objects of 1 folder.
…
```

Below that it lists what only an installation can say, such as whether a name is taken. `kermanich plan` tells you that later.

A mistake is named with its file and line, and with what you probably meant:

```sh m1 code=1
sed -i 's/copies:/copeis:/' targets/home/shop.yaml
kermanich check
```

```out
targets/home/shop.yaml:5: error: Service/shop: `copeis` is not known. Did you mean `copies`?
1 mistake in 2 objects of 1 folder.
```

```sh m1
sed -i 's/copeis:/copies:/' targets/home/shop.yaml
kermanich check --strict
```

- **A warning** is about something that is accepted, but does not do what you would expect. With `--strict` it counts as a mistake.
- **In CI** the same command needs no server and no login: [Plans in CI](ci.md).
- **`kermanich fmt`** puts files into one form, so that a change shows only what is different.

## Help while you type

```sh m1
kermanich schema
```

```out
Written:
  .kermanich/schema/targets.json
  .kermanich/schema/packages.json
  .vscode/settings.json
…
```

After that VS Code completes the names of fields and marks mistakes. It needs the extension "YAML" of Red Hat. For JetBrains the command prints what to enter in the settings. That way was not tried yet.

Keep these files in Git, so that everybody has them. After an update of kermanich write them again. `kermanich schema --check` ends with 1 when they are too old.

What a field means, without a browser:

```sh m1
kermanich explain Service.rollout
```

And for your shell:

| Shell | Line for its settings |
|---|---|
| bash | `source <(kermanich completion bash)` |
| zsh | `source <(kermanich completion zsh)` |

The one for fish is tested too. The one for PowerShell is there, and it is not certain that it ever ran.

## Try it on your computer

`kermanich dev up targets/home` starts a small virtual machine on your computer with an installation of your own, and applies that folder there. It runs on Linux with KVM, and on a Mac. [Try it on your own computer](laptop.md)

Without it, take a virtual machine with Debian 13 and go through [First service on one server](../try/first-service.md).
