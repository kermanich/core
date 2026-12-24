# What a test library says

`kermanich env serve` gives [environments](../develop/test.md) to one test process. The library starts it, writes questions to its input and reads answers from its output. Each is one line of JSON. This page is for whoever writes a library in another language.

**The pipe is the claim.** When the input ends, everything that was taken is given back, and the program ends. So a test that is killed leaves nothing behind.

```text
> {"id": 1, "call": "hello"}
< {"id": 1, "is": {"protocol": 1, "version": "0.1.0"}}
> {"id": 2, "call": "take", "pool": "shop", "wait": "10m"}
< {"id": 2, "is": {"env": "/test/shop-1", "name": "shop-1", "commit": "4f1c…"}}
> {"id": 3, "call": "patch", "env": "/test/shop-1", "object": "Service/web", "set": {"copies": 0.5}}
< {"id": 3, "error": {"code": "BadSpec", "text": "…", "fix": "…"}}
```

- `id` is a number that you choose. **Answers come in any order**, because a question that waits does not hold up the others.
- An answer has `is` or `error`. `code` stays the same between releases, `text` is for people, and `fix` says what to do. It may be empty.
- Ask `hello` first. Another `protocol` than 1 means that library and program do not fit.
- What the program writes to its error output is for the person who runs the test.

| `call` | Fields | Answer |
|---|---|---|
| `hello` | | `protocol`, `version` |
| `take` | `pool`, `namespace` if its name is not unique, `wait` | `env`, `name`, `commit` |
| `patch` | `env`, `object`, `set`: paths as in `kermanich patch` with their new values, `null` takes a field away. `wait` until it serves | empty |
| `address` | `env`, `object`, `port` if it has several | `host`, `port` |
| `secret` | `env`, `object`, `key` | `value` |
| `logs` | `env`, `object`, `lines` | `text` |
| `reset` | `env`, `wait` until it can be used again | empty |
| `give` | `env`. Twice is no error | empty |

`wait` is a time such as `30s`.

In the repository `sdk`, folder `env`: `talk.jsonl` holds questions with their answers, and `fake` answers them. The program and the four libraries are tested against this one file.
