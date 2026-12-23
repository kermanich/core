# Somebody else uses an address

A device that is none of our machines answers for the address of an `Entry`.

| Name | Urgent | Told after |
|---|---|---|
| `address:<address>/stranger` | yes | 1 minute |

## What it means

Callers may reach that device instead of you. It is mostly a mistake, such as a DHCP server that gives the address away. It can also be somebody who wants to get your callers. With TLS that device cannot show your certificate, so it can keep callers out, but not read what they send.

## What to do

- The alert has the hardware address (MAC) of the device. Find its port in the table of your switch.
- Take the address out of the range that your DHCP server gives away.
- If the device has to keep the address, give the `Entry` another one, and change your DNS.
- Put the machines that take callers into a network of their own, if you can.

## When it is over

It ends by itself when it was not seen for 5 minutes. The machines ask again every 30 seconds.
