# Why is it broken?

Begin with one command. It follows what the object needs, down to the cause, and says what to do next.

```sh skip="here nothing is broken"
kermanich why Service/shop
```

If that is enough, stop here. If not, find your case below. Go from top to bottom, and take the first question that you answer with yes.

## 1. Did your change arrive?

```sh skip="here nothing is broken"
kermanich status
```

Look at the line of your folder, and at the commit in it.

| What you see | What it means | Go on with |
|---|---|---|
| An older commit | It was not fetched yet, or it is refused | The sentence beside it. `kermanich sync` looks at once |
| A mistake with file and line | **Nothing was changed.** The state before goes on | [`kermanich check`](check.md) shows all mistakes together |
| It waits for a person | The plan would destroy something | [Approve a loss](../operate/approvals.md) |
| Your commit | It arrived | Question 2 |

## 2. Does it run?

```sh skip="here nothing is broken"
kermanich get Service/shop
```

You see each copy and its state.

| What you see | Likely | Look at |
|---|---|---|
| No copies, `NoRoom` | It asks for more than a machine has free | `kermanich node list`, and `resources` |
| `ImageUnavailable`, `ImageRefused` | Name, digest or login of the image | [Private images](images.md) |
| It waits for another object | That one is the cause | `kermanich why` of the other object |
| `Crashed`, `CannotStart` | The program itself | `kermanich logs Service/shop`. The last lines are mostly enough |
| `OutOfMemory` | The limit is too low, or the program leaks | [Checks and limits](health.md) |
| `CheckFailed` | It runs, but its check gets no good answer | [Checks and limits](health.md), then question 3 |
| All copies serve | It runs | Question 4 |

Every other word stands in [Faults by name](../reference/faults.md).

## 3. Does it answer itself?

Leave out everything between you and the program:

```sh skip="here nothing is broken"
kermanich connect Service/shop --local 8080
```

Then call `http://127.0.0.1:8080` from a second window. [How this works](look-inside.md)

- **No answer:** it is the program. Does it listen on the port that stands in `ports` of the container? Does it listen on all addresses, and not only on 127.0.0.1?
- **A good answer:** it is on the way there. Question 4.

## 4. Who cannot reach it?

**Another program.** Ask whether it may:

```sh skip="here nothing is broken"
kermanich why Service/shop --to Service/pay
```

The answer names the [`NetworkPolicy`](../reference/kinds/NetworkPolicy.md) that says no. If it may, look at the name and the port that it calls.

**Callers from outside.**

| What they get | Look at |
|---|---|
| The name is not found | The record at your DNS. [Addresses](../operate/addresses.md) |
| No connection | `kermanich why Entry/<name>`: is the address on a machine? Does a firewall let ports 80 and 443 in? |
| A warning about the certificate | `kermanich why Route/shop`. [Certificates](../operate/certificates.md) |
| 404 | No `Route` has this name or path, or the program itself does not know it |
| 503 | The `Route` is right, and no copy serves, or the program says so itself. Question 2 |
| 504 | The program took longer than `timeout` of the rule |

## 5. Is it slow, or wrong only sometimes?

- `kermanich logs Service/shop --times` shows all copies together. Is it always the same copy? Then compare its machine with the others: `kermanich get Service/shop`.
- Did it begin with a change? `kermanich history Service/shop` shows when what was changed, and by whom.
- `cpuMax` slows a program down without a message. Take it out and see. [Checks and limits](health.md)
- One request through several programs: [Tracing](../operate/tracing.md)

## Go back first, search later

If people are waiting and it began with a commit, take that commit back. [Change a program, and go back](change.md) shows how.

**The logs of a copy go when the copy goes.** Of a version that was rejected you keep the reason and its last line, with `kermanich why`. So if a copy is still in trouble, read its logs before you go back:

```sh skip="here nothing is broken"
kermanich logs Service/shop --one
```

## It is not your program

If several things broke at the same moment, look at the machines:

```sh skip="here nothing is broken"
kermanich alert
kermanich node list
```

[A machine does not answer](../alerts/machine-lost.md)
