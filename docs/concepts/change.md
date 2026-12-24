# The way of a change

You change a file. Some seconds later a program runs differently. This page follows the change, and says at each step what can stop it and where you see that.

```text
 commit --> read --> check --> plan --> gate --> store --> orders --> ready
                       |         |        |                   |          |
                    refused:  shown to  waits for         waits for   goes back
                    nothing   you       a signature       room, an    by itself
                    changes                               object ...
```

## The steps

**1. Read.** The core looks at your Git server every 30 seconds, or at once after `kermanich sync`. `kermanich apply` sends files from your computer instead. Only a commit that follows the last one counts. If somebody rewrote the history, nothing happens until a person says that it is right.

**2. Check.** All files of the target are read together. **One mistake stops all of it**, and the last good state stays. You see the same mistakes on your computer with [`kermanich check`](../develop/check.md).

**3. Plan.** The core compares three things: your files, what it wrote down before, and what is really there. The result is a list of lines. `kermanich plan` shows it and changes nothing. Each line says at its end, in brackets, how sure it is:

| Word | Meaning |
|---|---|
| `exact` | This will happen |
| `estimated` | Probably. The rest shows itself while it runs |
| `unknown until …` | It depends on something that does not exist yet |
| `cannot be checked` | Nobody can read the present state, such as a password in a cloud |

**4. The gate.** Every delete goes through one place in the code. It lets nothing pass that may [lose data](data.md), and no more than 10 deletes, or a fifth of a target, within an hour. Those wait for a signature. Everything else goes on.

**5. The store.** The new wish is written down, with who, when, the commit, the file and the line. Now it is safe from the loss of a machine.

**6. Orders.** Each object has a controller. It looks, does one step, and looks again, until wish and reality agree. An object waits for those that it uses: a program for its database, for example. For programs the core picks machines with room and sends them their part.

**7. Ready.** For a program, that is when its checks say so. A new version takes over [step by step](rollouts.md), and goes back by itself if it is worse.

After that the core goes on looking. What somebody changes by hand comes back, or is reported.

## When it does not get on

`kermanich why Service/shop` names the cause and what to do next. `kermanich status` shows everything that waits. The states:

| You see | It means |
|---|---|
| ready | Wish and reality agree |
| waiting for … | Something else has to come first. It names what |
| a question, or an operation that waits | A person decides. See [Data and signatures](data.md) |
| the same fault again and again | It is tried again after 1 second, then after longer, at most 5 minutes |

## What never happens

- **A file that is missing or cannot be read deletes nothing.** If a whole folder is gone, its objects go on and are only no longer looked after.
- **A connection that breaks changes nothing.** "No answer" means "unknown", and not "gone".
- **The core that stops in the middle does not start again from the beginning.** It writes down what it is about to do before it does it, and looks afterwards what became of it.
