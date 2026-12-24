# The protocol for engines

An engine is a program that looks after objects outside of the core: databases, or a cloud. This page is for people who want to understand one, or who think of writing one.

> **You cannot install an engine of your own yet** (planned). Those that exist come with a release: `postgres` and `aws`. The protocol can still change with every release. An engine that was built with an older SDK then has to be built again, or `kermanich upgrade finish` is refused.

## The idea

**An engine decides nothing by itself and remembers nothing.** The core gives it an object and everything that is known, and it names one next step. The core looks whether that step may happen, writes down that it is about to, and only then lets the engine do it. So there is one place that protects data, and a crash at any moment leaves a note of what was going on.

```text
 core                                      engine
  |-- Read: how is it? ------------------->|  looks outside
  |<- Found / NotFound / CannotTell -------|
  |-- Next: what now? -------------------->|  only thinks: no network, no clock
  |<- Call "create", loses nothing --------|
  | gate: may it?                          |
  | store: "about to create, token T"      |
  |-- Perform: do it, token T ------------>|  the only step that changes something
  |<- Done / Unclear / Refused ... --------|
```

## The requests

| Request | Answer | Rule |
|---|---|---|
| `Describe` | Its name, version, kinds | |
| `Check` | Faults of a spec | Without network |
| `Read` | `Found`, `NotFound`, `CannotTell` | **Everything that is not certain is `CannotTell`.** A missing right is not "not there" |
| `Next` | One step | The same input always gives the same answer. The time comes with the question |
| `Plan` | Lines of the plan | Changes nothing |
| `Perform` | What became of it | Only after `Next` has named the step and the core has written it down |
| `Find` | What an unclear call has made | By name or by the mark of the owner |
| `List` | Everything with the mark of this installation | To find what was left behind |

Engines for a cloud answer more: `Marked`, `Inventory`, `Adopt`, `Rights`, `Prices`, `Bill`. None of these changes anything.

## A step

| Step | Meaning |
|---|---|
| `Call` | Something is to be done outside. It says what may be lost. **If it says nothing, that counts as data**, and a person has to sign |
| `Children` | The complete list of other objects that this one needs |
| `Wait` | So many seconds, and why |
| `Settled` | As it should be. Look again after so many seconds |
| `Ask` | A person decides, with the possible answers |
| `Failed` | It cannot work with this spec |
| `Gone` | While it is being deleted: nothing is left outside |

Each `Call` also says how a repeat is made safe: by a token that the other side knows, by a name, by a mark, because it does no harm, or not at all.

## What becomes of a call

| Outcome | What the core does |
|---|---|
| `Done` | Looks once more, and goes on |
| `Working` | Asks again later, with the same token |
| `Refused` | Tries later, or stops if it is `permanent` |
| `Throttled` | Waits as long as the engine says |
| `Unclear` | Asks `Find`. Never does it a second time on a guess |
| `NeedsReplacement` | Stops. It never replaces a thing by itself |

## How it talks

Over a Unix socket in `/run/kermanich/engines/`, with messages in CBOR. Only the user of the core may call. An engine has a user of its own and gets a secret only from the courier, for the object it is working on.

The types with their comments: [`engine.rs`](https://github.com/kermanich/sdk/blob/main/crates/proto/src/engine.rs). The rules between them: [`CONTRACT.md`](https://github.com/kermanich/sdk/blob/main/CONTRACT.md).

## Does it do what it should?

`kermanich-conform` plays cases against the socket of an engine and looks whether it keeps the rules: the same answer twice, no change without `Perform`, a crash in the middle of a call. Every engine of ours passes it.
