# Versions, and what may be mixed

## The number

`0.<release>.<repair>`, such as `0.2.0`. All programs of a release have the same one.

- **A release** can bring anything new. Go from one to the next and leave none out.
- **A repair** changes no message between programs and nothing on the disks.
- **0.** in front means: this is early work. Names in files and commands can still change with a release. The notes of the release say it.

`kermanich status`, `kermanich member list` and `kermanich node list` show what runs where.

## What works together

| | May differ by |
|---|---|
| Members among themselves | one release, during an upgrade |
| A machine and the members | one release, newer or older |
| `kermanich` on your computer and the core | one release |
| Add-ons and the core | nothing. They come together |

A program that is too far away is refused, and says so.

## The format on the disks

Besides the release there is a second number, the **format** of what stands in the store. A new release goes on writing the old format until you say `kermanich upgrade finish`. So until then the old programs can come back, and after that they cannot. What only the new format can hold is refused until then. A new installation begins with the newest format. [Upgrade, and back](../operate/upgrade.md)

## Kinds

Each [kind](kinds/index.md) has a version of its own, such as `core/Service@1.0.0`. New fields come with a new version. An object keeps working when the version rises. You never write it.

If a new release reads a field more strictly, that counts from the next plan that you apply, never from the upgrade alone. [What changes when you apply again](changes.md)

A field that stands below "Planned" on the page of a kind is refused, so that nobody believes that it does something.

## What we need from the machine

| | |
|---|---|
| System | Debian 13 |
| Kernel | 6.12 or newer |
| Processor | x86-64 or ARM64. Both can be mixed, if every image exists for both: [why](known-faults.md#an-image-for-one-processor-only-in-a-mixed-installation) |
| On your computer | The command line for macOS and Linux |

## These pages

Each release has its own docs. The address says which: `/docs/0.2/`. `/docs/next/` belongs to what is not released yet.
