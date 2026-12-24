# The parts, and what fails without each

kermanich is a handful of programs on your machines. This page says what each one does, and what you notice when it is gone.

```text
   you, CI, the console                       your Git server
            |                                        |
            v                                        v
  +---------------------- a member ----------------------+
  |  core      what should be, plans, decides            |
  |  store     the same content on every member          |
  |  courier   hands secrets out      OpenBao keeps them |
  +------------------------------------------------------+
            |  orders                    ^  what is
            v                            |
  +------------------ every machine ---------------------+
  |  agent     makes it true: images, disks, network     |
  |  holder    one beside each copy, keeps it running    |
  |  proxy     requests from outside, and http inside    |
  +------------------------------------------------------+
```

A **member** is a machine with a core. There are one, three or five. The others run only your programs. A member can do both.

## What each part does

| Part | Program | What it does |
|---|---|---|
| Core | `kermanich-core` | Reads your files, compares them with what is there, and gives orders until both agree. One member leads, the others answer questions and wait to take over |
| Store | in the core | What should exist, what was seen, and who changed what. A change counts when more than half of the members have it on their disks |
| Courier | `kermanich-courier` | Decides which copy may have which secret, and sends it so that only that machine can read it |
| OpenBao | `openbao` | Keeps the values of secrets, encrypted |
| Agent | `kermanich-node` | Runs on every machine. Fetches images, makes networks and disks, starts and stops copies, reports |
| Holder | `kermanich-hold` | One for each copy. Keeps its logs and starts it again when it ends |
| Proxy | Envoy, as a copy of ours | Takes requests from outside for your [routes](../reference/kinds/Route.md), and carries `http` and `grpc` between programs |
| Console | `kermanich-ui` | Shows all of it in a browser. It has no rights of its own |

## What happens when one is gone

**Programs that run do not need the core.** That is the most important line on this page.

| Gone | Goes on | Does not | Comes back |
|---|---|---|---|
| One of three members | Everything | Nothing. Another one leads within seconds | By itself, or [replace it](../operate/dead-machine.md) |
| Two of three members, or the only one | Programs, their addresses, names, routes and secrets that they have. Also after a machine started again | Every change. A lost machine is not replaced by others, and nothing is scheduled | When one more is there. If they never come back: [Members are lost](../operate/lost-members.md) |
| The agent on a machine | Its programs and their network | Health checks pause. After 30 seconds the machine counts as lost, if its neighbours do not see it either | systemd starts it again. It takes over the copies that run |
| A holder | All other copies | Its own copy is stopped and started again | By itself |
| The proxy of a machine | Connections that do not go through it | Requests from outside to that machine. An [address that moves](../operate/addresses.md) goes to another one | By itself |
| OpenBao or the courier | Copies that run, also after they or their machine start again | A new copy on a machine that does not have its secret yet | When it is back |
| The console | Everything. Use the command line | – | – |
| Git | Everything as it is | New commits | When it is back. `kermanich apply` works meanwhile |
| A whole machine | Its programs start on others | Those with a disk on it [wait for you](storage.md) | |

## Where it keeps what

| Place | Content | When it is lost |
|---|---|---|
| `/var/lib/kermanich` on members | The store and OpenBao | The other members have the same. All gone: [restore](../operate/restore.md) |
| `/var/lib/kermanich-node` on each machine | Copies, images, keys of the machine | The machine joins again as a new one |
| The volume group of a machine | Your data in volumes | **No other machine has it.** Set up a [backup](../operate/volume-backup.md) |
| `/etc/kermanich` | Setting files, keys | [Setting files](../reference/settings.md) |
