# Targets, namespaces and IDs

Three words that decide what belongs together: what one folder owns, where an object lives, and how kermanich knows that it is still the same one.

```text
 your repository                          the installation "home"

 packages/shop/        <- shared          /shop
 targets/test/         -- applies to -->  /shop/test
   target.yaml                              Service/web
   web.yaml                                 Postgres/orders
 targets/live/         -- applies to -->  /shop/live
   target.yaml                              Service/web
                                            Postgres/orders
```

## Target

A folder with a `target.yaml`. It is the unit that is planned, applied and taken back.

```yaml
target: 01kd1zq8m4s6v0x2y4z6a8b0c4
installation: home
namespace: /shop/live
```

- **`installation`** is a protection. Another installation refuses these files, so nobody applies the test to production by mistake.
- **`target`** is its permanent ID, from `kermanich id`. A copied folder needs a new one. With the same ID the second folder is refused, and the first goes on.
- **Everything in the folder belongs to it.** An object belongs to one target only.

## Namespace

A place in a tree, such as `/shop/live`. What you set for `/shop` holds for everything below it: [roles](people.md), [limits](../operate/limits.md), network rules. A limit further down can only be tighter.

A folder with a `namespace.yaml` inside of a target is a namespace of its own below it.

Two objects of one kind cannot have the same name in one namespace. In two namespaces they can: `Service/web` in `/shop/test` and in `/shop/live` are two programs.

## ID

Names are for people. kermanich itself uses IDs, which never change.

| You do | What happens |
|---|---|
| Rename a file, or move an object to another file of the target | Nothing. Files are only where it is written |
| Change the `namespace` of a target | Its objects move. The plan says so |
| Change the name of an object | **That is a new object, and the old one is deleted.** If it holds data, a signature is needed |
| Copy a folder and forget the ID | It is refused, with the line |

## What removes an object

| In your files | What happens |
|---|---|
| One object is gone from a folder that can be read | It is deleted, as the plan shows. After a signature if it holds data, or if more than 10 objects or more than a fifth of the target go within one hour |
| The whole folder is gone | **Nothing is deleted.** The objects go on without anybody who looks after them. When the folder returns, they belong to it again |
| `retire: true` in `target.yaml` | Everything of the target is deleted, after a signature |
| The repository cannot be reached | Nothing |

## Move an object to another target

There is no way to hand an object over (planned). While one target has it, another one that wants the same object in the same namespace is refused: "exists already and belongs to …". A program without data you can take out of the one and put into the other, with a gap between. **For data, move the whole namespace** by its `target.yaml`, or copy the content yourself.
