# One package, several places

The same programs run in a test and for real, and only a few things differ: a name, a number, a password. Write what is the same once, as a package. Each place then says only what is different there.

There are two ways to say it, and they go together:

- **A parameter** for what differs everywhere, such as the domain. The package names it, and each place sets it once.
- **An own object with the same name** for everything else. It can change any field, also one that the package did not think of.

## 1. The package

A package is a folder with files. It says nothing about where it runs.

```yaml m1:/root/toys/packages/toys/toys.yaml part
kind: Service
name: toys
spec:
  copies: "{copies}"
  ports:
    - {port: 80, to: http, protocol: http}
  pod:
    containers:
      main:
        image: docker.io/library/busybox@sha256:5b0da975d434fb4475a57a353c505122dffbe8b066b7414a3a4391e20bc41028
        command: [sh, -c, "echo Toys > /tmp/index.html; exec httpd -f -p 8080 -h /tmp"]
        user: 1000
        env: {LOG_LEVEL: info, SHOP_URL: "http://{domain}/"}
        ports: {http: 8080}
        resources: {cpu: 50m, memory: 32Mi}
---
kind: Route
name: toys
spec:
  hosts: ["{domain}"]
  to: Service/toys
---
kind: Config
name: samples
spec:
  values: {SAMPLES: "yes"}
```

`{domain}` and `{copies}` are its parameters. The file `package.yaml` says which there are:

```yaml m1:/root/toys/packages/toys/package.yaml part
name: toys
parameters:
  domain: {type: host, about: The name under which people reach the shop.}
  copies: {type: number, default: 1}
```

`domain` has no default, so every place has to set it. All types: [package.yaml](../reference/settings.md#package-yaml).

## 2. The places

Each place is a folder with a `target.yaml`, which we call a target. It names the package, and a namespace of its own:

```yaml m1:/root/toys/targets/test/target.yaml
target: 01kd1zq8m4s6v0x2y4z6a8b0c2
installation: home
namespace: /toys/test
packages:
  - from: packages/toys
    parameters: {domain: toys.test.example.com}
```

```yaml m1:/root/toys/targets/live/target.yaml
target: 01kd1zq8m4s6v0x2y4z6a8b0c4
installation: home
namespace: /toys/live
packages:
  - from: packages/toys
    parameters: {domain: toys.example.com, copies: 3}
```

For your own, `kermanich id` prints a new ID for each `target.yaml`.

## 3. What else is different there

Write an object with **the same kind and the same name** into the folder of the target, and in it only what differs. Here the real shop gets one more setting, loses another one, and has no samples:

```yaml m1:/root/toys/targets/live/changes.yaml part
kind: Service
name: toys
spec:
  pod:
    containers:
      main:
        env: {CURRENCY: EUR, LOG_LEVEL: null}
---
kind: Config
name: samples
remove: true
```

| In the package is | The target writes | Result |
|---|---|---|
| a field with fields below it | the same field | They are put together, field by field |
| a number, a text or **a list** | the same field | That of the target counts, **the whole list** |
| any field | `null` | The field is gone |
| an object | `remove: true` instead of `spec` | The object does not exist in this place |
| nothing | an object with a new name | It exists only in this place |

The values of the parameters go in first, and then what the target writes. So an own object always has the last word.

## 4. Look

```sh m1 code=2
cd /root/toys
kermanich plan targets/test
```

```out
…
+ Config/samples …
+ Route/toys …
…
+ Service/toys …
4 change…
```

```sh m1 code=2
kermanich plan targets/live
```

```out
…
+ Route/toys …
…
+ Service/toys …
3 change…
```

There are no samples in the second one. The exit code 2 only says that there are changes.

```sh m1
kermanich apply targets/live
kermanich get Service/toys -n /toys/live -o yaml
```

```out
…
  copies: 3
…
        env:
          CURRENCY: EUR
          SHOP_URL: http://toys.example.com/
…
```

Later, `plan` names the file and the line of each value that changes, and for a parameter also where it was set. Change the domain in the target and the CPU in the package:

```sh m1 code=2
sed -i 's/toys.example.com/shop.example.com/' targets/live/target.yaml
sed -i 's/cpu: 50m/cpu: 60m/' packages/toys/toys.yaml
kermanich plan targets/live
```

```out
~ Route/toys
    ~ hosts… packages/toys/toys.yaml:20, domain set in targets/live/target.yaml:6 …
~ Service/toys
    ~ pod.containers.main.env.SHOP_URL … http://toys.example.com/ -> http://shop.example.com/, restarts, packages/toys/toys.yaml:13, domain set in targets/live/target.yaml:6 …
    ~ pod.containers.main.resources.cpu … 50m -> 60m, restarts, packages/toys/toys.yaml:15 …
2 changes…
```

One line in the target changed the name in both objects.

## Rules for parameters

- **Forgotten or misspelt names are refused**, with file and line. So is a value of another type:

  ```text
  error: targets/live/target.yaml:5: packages/toys needs the parameter `domain` (host)
         targets/live/target.yaml:6: `domian` is no parameter of packages/toys. Did you mean `domain`?
  ```

- **Quotes** are needed when the value begins with `{`, and inside of `[ ]` and `{ }`. Without them YAML reads a brace as a map. That is refused too.
- **`"{copies}"` alone keeps its type**: it is a number here. Inside of a text it becomes text.
- **Not in names.** `kind`, `name` and the keys of a map cannot contain one. Another value would delete one object and make another, together with its data.
- **Never for a password.** It would stay in Git for ever. Write a [Secret](../reference/kinds/Secret.md). What looks like a key is refused.
- **No conditions, no loops, no calculation**, and no parameter in the value of another one. Write the object in the target instead.
- **Every other brace is text.** JSON in a `Config` needs no care. Only `{name}` of a parameter that this package declares counts. If a text needs exactly these letters, give the parameter another name.
- **They count in the files of the package only.** In the files of a target `{domain}` is text.

## Watch out for these

- **A wrong name makes a new object.** If you write `name: tosy` in a target, nothing is changed in `toys`. With `remove: true` it is refused, otherwise `plan` shows a `+` where you expected a `~`.
- **Lists are not put together.** Whoever wants to add one port or one entry to `uses` has to write all of them, or make the list a parameter.
- **A value that stands in several objects** should be a parameter. If a target changes it by an own object and forgets one place, that is no mistake for `plan`: the value of the package counts there.

## Not everywhere at once

Without more, a change of the package counts in all places at the next commit. To let it reach them one after the other, let each target take the package from one commit. `parameters` stands beside it:

```yaml part
packages:
  - {from: packages/toys, commit: "3f1c5a7e9b2d4f60718293a4b5c6d7e8f9012345"}
```

A [Promotion](../reference/kinds/Promotion.md) can raise that commit from place to place, as long as all stays healthy. If the new package asks for one more parameter, nothing changes in that place until you set it there. A default avoids that.

All fields of `target.yaml`: [setting files](../reference/settings.md#target-yaml).
