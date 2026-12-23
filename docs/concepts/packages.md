# Packages, and what a target sets

The same programs run in several places, and a few things differ. A **package** is a folder with what is the same. A [target](targets.md) is one place, and says what differs there.

```text
 packages/shop            targets/test            targets/live
 --------------           ------------            ------------
 Service/shop       -->   packages: shop    and   packages: shop
 Route/shop               domain = test...        domain = shop...
 "{domain}"                                       Service/shop: 5 copies
```

A package alone makes nothing run. The same one may be in many targets, and each makes objects of its own out of it, with IDs, disks and secrets of their own.

## What counts in the end

Three things are put together, always in this order:

1. The files of the package.
2. The values of its parameters, for each `"{name}"` in them.
3. Objects of the target with the same kind and name. **They have the last word.**

Fields are put together one by one. A list is replaced as a whole. `null` takes a field away, and `remove: true` a whole object.

There are no conditions, no loops and no functions. So the result can be said in one sentence, and `kermanich plan` can name the file and line of every value, and for a parameter also the place where it was set.

## Which state of a package

| Written in the target | What it gets |
|---|---|
| Only the folder | The package as it is in the same commit. A change reaches all targets at once |
| The folder with `commit` | The package as it was at that commit. A change reaches this target when somebody raises the number |

With the second one you try a change in one place first. A [Workflow](../reference/kinds/Workflow.md) with a [Promotion](../reference/kinds/Promotion.md) can do that for you, target by target.

## What stays safe

- **An object that disappears from a package** disappears from every target that takes it from this commit. If it has data, each of these deletes waits for a [signature](data.md) of its own.
- **A package that cannot be read** is a mistake, and nothing changes in the target.
- **Another name is another object.** So names cannot contain parameters.

Step by step: [One package, several places](../develop/packages.md).
