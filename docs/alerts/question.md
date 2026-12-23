# Something waits for a person

An object cannot go on until somebody decides or signs.

| Name | Urgent | Told after |
|---|---|---|
| `question:<namespace>/<object>#<operation>` | no, except for a machine that shall be switched off | 30 minutes, for a machine at once |

## What it means

kermanich never destroys data by itself, and never guesses when a wrong guess can destroy some. So it asks. While it waits, it leaves everything as it is.

## What to do

The alert has the command. There are two kinds:

| Command | What it is |
|---|---|
| `kermanich answer <question>` | Shows the question and the answers. Say it again with your answer behind it |
| `kermanich approve <operation>` | Shows what would be lost, and wants the [signature](../operate/approvals.md) of somebody who may approve it |

- **DataMissing:** the disk of an object is on a machine that is dead. Read [A machine is dead](../operate/dead-machine.md#4-decide-about-the-disks) before you answer. One of the answers makes an empty disk.
- **A machine is lost, and programs wait until somebody lets it be switched off:** your signature lets the core take its power. Then those programs start elsewhere.
- **You do not want it:** `kermanich cancel <operation>`, or take the change back in your files.

## When it is over

When it is answered, signed or cancelled, or when the reason for the question is gone.
