# Ports and addresses

What has to be open, for your firewall and for your network plan.

## Between your machines

| Port | From | To | What |
|---|---|---|---|
| 14600/udp | all machines | all machines | The tunnel (WireGuard). Everything that programs say to each other goes through it |
| 14610/tcp | all machines | members | Machines talk to the core, with TLS |
| 14611/tcp | members | members | The store, with TLS |
| 8201/tcp | members | members | OpenBao, which keeps the secrets, with TLS |
| IP protocol 112 | machines of an `Entry` with `l2` | the same | VRRP: who has the address. It is no port |
| 3784/udp | your routers | machines of an `Entry` with `bgp` | BFD: is the other one still there |

## From outside

| Port | To | What |
|---|---|---|
| 80/tcp, 443/tcp | machines of an [Entry](kinds/Entry.md) | Your users. Other ports can be set there |

**Nothing else has to be open to the internet.** SSH is yours, and we do not need it.

The web console listens on `127.0.0.1:7600`, which only the machine itself reaches. Port 14620/tcp is used within the tunnel only.

## To the outside

| To | For |
|---|---|
| Your registry, 443/tcp | Images |
| `deb.debian.org`, `security.debian.org` | Packages of Debian, and updates |
| `github.com` | OpenBao at setup, and GoBGP if you use BGP. Without internet: `setup --from` |
| Your Git server | Your files |
| The address in `backup setup` | Backups |
| `acme-v02.api.letsencrypt.org`, 443/tcp | Certificates for a [Domain](kinds/Domain.md) |
| Whoever is told of [alerts](../alerts/index.md) | Mail or a webhook |

## Addresses that are taken

Inside, addresses of 100.64.0.0/10 are used. **Your own network must not use any of them.** A machine with a way into this range is not let in.

| Range | For |
|---|---|
| 100.64.0.0/11 | Copies of programs, 256 addresses for each machine |
| 100.104.0.0/13 | Copies of a `StatefulService`, which keep their address |
| 100.112.0.0/14 | Services |

Some providers use this range between themselves and their customers. If the address of your machine is one of them, it does not work there.
