# Docs of kermanich

kermanich runs your programs on your own servers and in AWS. You describe in files what should run. It makes that true, and keeps it true.

> Early work. Do not put anything on it that you cannot lose.

| You want to | Go to |
|---|---|
| see it run on your own computer, with Linux or a Mac | [Try it on your own computer](develop/laptop.md) |
| see it run on a server, in 5 minutes | [First service on one server](try/first-service.md) |
| see it survive | [Survive the loss of a server](try/lose-a-server.md) |
| know what is different | Coming from [Kubernetes](try/from-kubernetes.md) or [Terraform](try/from-terraform.md) |
| understand how it works | [The parts, and what fails without each](concepts/parts.md) |
| give a program a database, files, a schedule | [Develop](develop/web.md) |
| write it once for test and production | [One package, several places](develop/packages.md) |
| find mistakes while you write | [Write and check files on your computer](develop/check.md) |
| see the plan in a pull request | [Plans in CI](develop/ci.md) |
| run it for real | [Plan your servers](operate/plan.md) |
| run it in AWS | [The first machines in AWS](aws/from-empty.md) |
| know what protects you | [What protects you, and what does not](security/model.md) |
| look up a field, a command or a fault | [Kinds](reference/kinds/index.md), [commands](reference/commands.md), [faults](reference/faults.md) |
| find out why a program does not work | [Why is it broken?](develop/broken.md) |
| get through a bad night | [A machine is dead](operate/dead-machine.md) |

## How these pages work

- **A block of commands says where to run it.** "On m1" means as root on the server that you call `m1`. The dark block is what you type. The pale block below it is what you see.
- **A yellow word like `<token>` stands for something of yours.** An earlier step has printed it, or it is your address or name.
- **`…` stands for text that differs from time to time.**
- **A program runs the guides.** It types the commands of a page on real machines and compares what they print. Below the title you see when it did that last. A command that no test runs says "Not tested" and why.
- **"(planned)" means: not there yet.** Nothing else on these pages is a promise.
