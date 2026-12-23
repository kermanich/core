# The memory of a machine has errors

The machine found errors in its memory.

| Name | Urgent | Told after |
|---|---|---|
| `hardware:<machine>/memory/<what>` | for `uncorrected` yes, for `corrected` no | at once |

## What it means

| What | Meaning |
|---|---|
| `uncorrected` | An error that could not be repaired. A program may have crashed, or may have worked with wrong data |
| `corrected` | At least 50 errors within a day on one module, all of them repaired. The module often gets worse |

Only machines with ECC memory can say this. **One without ECC says nothing**, and a bad cell shows there only in a memory test.

## What to do

- `kermanich node health <machine>` names the module, if the machine knows it.
- **Move the programs away:** `kermanich node drain <machine> --why "bad memory" --for 24h`.
- Switch the machine off and replace the module. Before that, push all modules firmly into their places: sometimes that is all.
- `kermanich node undrain <machine>` lets programs in again.
- **After an uncorrected error**, look at what that machine wrote last, above all databases.
- `close: [memory]` in an [Upkeep](../reference/kinds/Upkeep.md) keeps new programs away from such a machine by itself. `kermanich node open <machine>` ends that after the repair.

## When it is over

`corrected`: when fewer than 50 errors were seen within a day. `uncorrected`: when none was seen for a day. A restart does not hide them.
