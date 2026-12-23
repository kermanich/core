# Limits and zones

So that one team cannot take everything, and one room cannot stop everything.

## How much a namespace may take

```sh skip="shows the way. Limits have tests of their own"
kermanich limit set /shop --cpu 8 --memory 16Gi --disk 100Gi --copies 50
kermanich limit list
```

- It counts for `/shop` and everything below it.
- `set` changes only what you name. `--cpu none` lifts one part, and `kermanich limit remove /shop` all of it.
- `kermanich plan` says before a change that it would go over the limit.
- Not counted: disks and objects in a cloud.

## Copies in different places

```sh skip="needs machines in several places"
kermanich node label m1 zone=a
```

Give every machine the place where it stands. Copies of a `Service` then go to different zones first. To insist on it:

```yaml part
requires: {survives: zone}
```

in the `spec` of the `Service`. If that is not possible, a copy waits, and `kermanich why` says so.

**Take three zones or one, not two**: [Plan your servers](plan.md#places). Copies with a disk on their machine never move to another zone.
