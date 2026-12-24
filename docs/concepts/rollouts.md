# Rollouts

How a new version of a [Service](../reference/kinds/Service.md) takes the place of the old one, and how it goes back.

## What is a new version

A change that a running program would notice: another image, variable, file, port or check, or a new value in a [Config](../reference/kinds/Config.md) that it uses. **The number of copies is not one**, so more copies never start a rollout. In the [reference](../reference/kinds/Service.md#fields) the column "A change" says it for each field, and the plan says `restarts`.

## The course

```text
 before    first copy     steps, if you set them    the rest     watch      stable
 jobs      alone for      5 % ... 25 % ...          in batches   30 min
           1 minute       each at least 5 min
   |          |              |                         |            |
   +----------+--------------+-------------------------+------------+--> worse?
                                                                        back to the
                                                                        last stable one
```

1. **`before`:** jobs that have to succeed first, such as a change of the tables of a database.
2. **One new copy.** It has to be healthy for a minute, alone, before anything else is touched.
3. **`steps`,** such as `[5%, 25%]`: so much of the traffic goes to the new version, for at least `hold`. Without steps this part is left out.
4. **The rest in batches.** `maxExtra` says how many copies may be too many meanwhile, `maxDown` how many too few. By default none is too few.
5. **Watch.** The version is `stable` only after 30 minutes with all of the traffic. The next change waits for the end of that. If you do not want to wait: `kermanich rollout skip Service/<name>` when this version is good, `kermanich rollout back Service/<name>` when it is bad. While you try things out, `watch: 30s` in the file is better. In an installation for tests a [patch](../develop/test.md), or its end, does not wait: it ends the watch. The version to go back to stays the last one that was watched to its end.
6. **`after`:** jobs that run once it is stable.

## When it goes back

- A copy does not get ready, or ends again and again.
- More than 1 % of the requests fail. You can set other limits in `checks`, also for the time of an answer.
- Nothing gets on for 10 minutes (`deadline`).

It goes back to the last version that was `stable`, not simply to the one before. **The version that failed is remembered and not tried again by itself.** Change something, or say `kermanich rollout retry`.

**No numbers are no good news.** If the numbers are missing, the rollout waits, then asks you, and goes back after an hour without an answer. If hardly anybody calls the service, it waits three times as long, and then goes on if the copies stay healthy.

**If both versions get worse at the same time,** the new one is probably not to blame. Then the rollout pauses and asks.

## Programs that cannot run twice

| You have | What happens |
|---|---|
| `oneVersionOnly: true` | All old copies stop before a new one starts. There is a gap |
| A [Volume](../reference/kinds/Volume.md) on the machine | The disk has one writer. The old copy ends first |
| A [StatefulService](../reference/kinds/StatefulService.md) | One number after the other, and never two with the same number |
| A [NodeService](../reference/kinds/NodeService.md) | One machine first, then a tenth of them at a time |

A program that writes to a volume does not go back by itself after a fault: the old version may not understand what the new one wrote. The rollout pauses, and you decide.

## By hand

```text
kermanich why Service/shop        where it is, and what it waits for
kermanich history Service/shop    all versions, with who and when
```

What else you can order stands under [`kermanich rollout`](../reference/commands.md#kermanich-rollout). **The best way back for good is a commit** that takes the change back. Otherwise your files say one thing and the programs do another.
