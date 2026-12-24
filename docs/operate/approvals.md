# Approve a loss

A change that destroys data waits until a person signs it with a key. This page shows how you become that person, and how you sign.

## Who may sign

Root on a member adds the first one. After that, each new one needs a signature of those who are there.

The best key is one that nobody can copy, on a security key such as a YubiKey or in a phone. Make it on your computer:

```sh skip="needs a finger on a security key"
ssh-keygen -t ed25519-sk
```

Copy the file that ends in `.pub` to a member and add it:

```sh skip="needs a security key"
kermanich approver add ann /root/ann.pub
```

For a test, an ordinary key works too. Whoever copies that file can sign, so you have to say that you accept that:

```sh m1
ssh-keygen -q -t ed25519 -N '' -f /root/approver
kermanich approver add root /root/approver.pub --software
```

```out
…
```

```sh m1
kermanich approver list
```

```out
root  software key  /
  ssh-ed25519 …
```

With `--namespace /shop` somebody may sign for that namespace and everything below it only.

## Sign

`kermanich status` shows what waits, what would be lost, and the command:

```sh skip="nothing waits here"
kermanich approve <operation> --key /root/approver
```

It shows once more what is lost, and asks. What you see is made from the very bytes that you sign, so a wrong display cannot trick you.

**If your key is on another computer**, print what has to be signed, sign it there, and bring the signature back:

```sh skip="needs a second computer with the key"
kermanich approve <operation> --print
kermanich sign <content>
kermanich approve <operation> --content <content> < signature
```

The first and the last command run on a member, the one in the middle where the key is.

## Many at once

A commit that takes away more than 10 objects, or more than a fifth of a target, looks like an accident: an empty checkout, a wrong folder. So **each** of these objects waits for a yes, also one that holds no data. What waits counts for as long as it waits. A question about data counts too, and so does what the next commit takes away. It does not go by itself after an hour, or ever.

<!-- test m1
set -e
mkdir -p /root/words/targets/home
printf 'target: 01kd1zq8m4s6v0x2y4z6a8b0f2\ninstallation: home\nnamespace: /words\n' > /root/words/targets/home/target.yaml
for n in $(seq 14); do printf 'kind: Config\nname: word-%s\nspec: {values: {WORD: "%s"}}\n' $n $n > /root/words/targets/home/word-$n.yaml; done
cd /root/words
kermanich apply targets/home
-->

Here twelve of fourteen settings go:

```sh m1 code=3
cd /root/words
rm targets/home/word-1*.yaml targets/home/word-[2-7].yaml
kermanich apply targets/home
```

```out
…
…waits for: kermanich approve …
…
```

Read first what waits. This is the moment in which a mistake is still free:

```sh m1 until=1m
kermanich status
```

```out
…
Config/word-1 in /words: … waits for a person
…
  kermanich approve …
…
```

If all of it is meant, sign the whole plan. `kermanich status` shows its number, too. Every object is shown once more, with what is lost. `--yes` leaves out the last question, which you would answer with `12 losses`:

```sh m1
kermanich approve --yes --key /root/approver \
  --plan $(kermanich status | sed -n 's/.*kermanich approve --plan //p')
```

```out
…
```

<!-- test m1 until=2m
kermanich status | grep 'kermanich approve' || echo nothing waits
kermanich get Config -n /words | grep -c word
---
nothing waits
2
-->

- **Not between an upgrade and its end:** until `kermanich upgrade finish` it is refused, because the old programs do not know it. Give the numbers then, as above.
- **It is one signature**, so with a security key you touch it once. It counts for exactly the objects that you saw, for exactly what they lose, and for a day.
- **First goes what uses something**, and only then what it used. You need not come back for what it used.
- **Parts ask when it is their turn**, such as the disks of a `StatefulService`: only its class knows whether they go. `kermanich status` shows them with the same plan, and one more signature with `--plan` is enough for all that ask at that moment. Parts can also ask one after the other: with a `Postgres` it is its service, then its disk, once more before the disk is destroyed for good, and then its password. So look at `kermanich status` again until nothing waits.
- **What is different asks again:** an object that would lose something else, one that a later commit takes away, and one that was back in the files meanwhile. After a restore from a backup every yes that was not used yet is gone. A signature from before the restore counts for nothing in the restored installation, so sign again.
- **If only some of them are meant,** give their numbers: `kermanich approve op-… op-…`. Each of these is signed by itself and counts for one hour, and what they used asks in a second round.

## If you do not want it

Do not sign. Until somebody does, the object works as before, however long that takes. Put it back into the files, and the question is gone.

`kermanich cancel <operation>` says no at once. The object stays, together with what it needs. But as long as your files do not name it, the next plan asks again.
