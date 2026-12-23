# The web console

See what runs, find out why something does not, read logs, open a terminal, look at plans, and decide what waits for a person. Everything in it can be done with commands too.

## Open it

`kermanich setup` installs it on every member. It listens only on the machine itself, at port 7600. From your computer:

```sh skip="needs a browser"
ssh -L 7600:127.0.0.1:7600 m1
```

Then on `m1`, as root or as a member of the group `kermanich`:

```sh skip="needs a browser"
kermanich ui
```

It prints a link that works once, for 2 minutes.

- **Without roles everybody who gets in may do everything.** [People and rights](people.md) says how to change that, and how to let people sign in with your provider.
- Buttons that your role does not allow stay in sight and say which role is needed.
- **A signature is never made in the browser**: [Approve a loss](approvals.md).
- `/` finds an object, `?` shows all keys.

## Let it write to Git

Without settings the console writes nothing, and only makes plans. With `commits` in [ui.yaml](../reference/settings.md#etc-kermanich-ui-yaml) it can commit a change to a branch of your repository.

- Give it a login of its own that may write to this repository only.
- Rules about who has to look at a change belong into your Git server. They stay in force.
- After a change of the file: `systemctl restart kermanich-ui`. That signs everybody out.

A repository on the same machine (`file://`) has to belong to the user `kermanich-ui`, and the core has to be able to read it. The service may write only to its own folder, so it also needs a drop-in for systemd with `ReadWritePaths=<repository>` and `UMask=0022`.

## Behind a proxy

The console has no TLS, and refuses every address but the one of the machine itself. For more people put a proxy with TLS on the same machine, and write the name into [ui.yaml](../reference/settings.md#etc-kermanich-ui-yaml):

```yaml part
names: [console.example.com]
```

The proxy has to keep the header `Host` and pass WebSockets on. If people sign in with a provider, the console must be open at exactly the address that you gave as `--console`.
