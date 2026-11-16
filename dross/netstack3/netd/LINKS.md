# Links added at run time (ONET 4 and 5)

The Linux personality's `/dev/net/tun` and rtnetlink reach netd through two more kinds of ONET channel. Their first
user is stock tailscaled with a real TUN device (`--tun=tailscale0`), in place of its userspace network stack and
SOCKS5 proxy: every program then reaches tailnet addresses directly, through one TCP/IP stack.

Only unixd holds the ONET service, and it allows both kinds to root (CAP_NET_ADMIN on Linux) only.

## ONET 4: a raw-IP link

unixd creates one with `ONET\x04\0\0\0`, then `u32` MTU (576 to 2000, at least 1280 if IPv6), then the link's name
(1 to 15 bytes of `[a-z0-9_.-]`, unique among links), and transfers one new channel endpoint. netd answers first on
that endpoint with eight bytes, an `i64`: the link's index, or a negative Linux errno (EEXIST for a name in use,
EINVAL, ENOBUFS when four are open), after which it closes the endpoint. After a nonnegative answer the endpoint speaks
[OIPL v1](../../unix/ip-link/PROTOCOL.md) with unixd in the driver's role: unixd sends Info first (MTU equal to the
one asked for, families, up, generation), then Packet and Link; netd sends Packet. A link carries traffic while both
its driver says up (Info, Link) and its owner has set it up (ONET 5 opcode 7, as `ip link set up`); it starts
administratively down, as a new TUN device does. The link has no address and no route until ONET 5 gives it some.
Closing the endpoint removes the link, its addresses and routes, and fails the connections that used them.

netd holds at most four such links.

## ONET 5: link configuration

`ONET\x05\0\0\0` with one new channel endpoint opens a configuration channel. Requests and replies follow ONET's
socket rules: a little-endian `u32` opcode then its payload; a reply starts with an `i64`, zero or more on success,
a negative Linux errno on failure. Names are 16 bytes, NUL-padded. An address is `u8` family (4 or 6), `u8` prefix
length, 2 reserved zero bytes, 16 address bytes (IPv4 in the first four).

| Opcode | Request | Reply |
| --- | --- | --- |
| 1, list links | empty | count, then per link 64 bytes: index `u32`, flags `u32` (Linux IFF_UP, IFF_RUNNING, IFF_LOOPBACK, IFF_POINTOPOINT, IFF_BROADCAST, IFF_MULTICAST), MTU `u32`, type `u16` (Linux ARPHRD: 1 Ethernet, 772 loopback, 65534 none), 2 reserved, 6-byte MAC (zero for none), 2 reserved, name (16), 24 reserved. Loopback is `lo`, the external links `eth0` and `eth1` |
| 2, list addresses | empty | count, then per address: index `u32`, address (20) |
| 3, add address | name, address | 0; EEXIST if present; ENODEV if no such link; only ONET 4 links |
| 4, delete address | name, address | 0; EADDRNOTAVAIL if absent |
| 5, add route | name, destination address (prefix length significant), `u32` metric | 0; only ONET 4 links |
| 6, delete route | name, destination address | 0; ESRCH if absent |
| 7, set link | name, `u32` up (0 or 1), `u32` MTU or 0 | 0; only ONET 4 links; an MTU other than the link's is EINVAL |
| 9, DNS server | empty | count (0 or 1), then an address (20): netd's default DNS server, from a lease or the configuration, if it listens on port 53 |
| 8, DNS for domains | name, server address, `u32` count, then count NUL-terminated domain suffixes (`.`, the root, is every name) | 0; replaces what that link set before; count 0 clears it |

Index 1 is loopback and 2 the first external link, as unixd's dumps already say, 3 the second external link, and
ONET 4 links 4 to 7.
Routes added here go into the main table ahead of the default route: they only ever name ONET 4 links, so the wired
and Wi-Fi links' own routes and source tables (see the two-link notes in netd/README.md) are unchanged. A route's
destination must not be the default route; tailscaled's exit-node routes need policy routing, which this doesn't
offer, and tailscaled runs without it when rtnetlink's rule requests fail.

The resolver sends a name to a link's DNS server when the name is one of that link's domain suffixes or below one,
and otherwise to the default link's as before. tailscaled's MagicDNS server is 100.100.100.100, which its link routes.
unixd gives the first name server in `/etc/resolv.conf` every name (`.`), as the C library asks it first: tailscaled
names MagicDNS alone there when the tailnet also has split DNS routes (`tdf.sh` to a tailnet server), which a search
list can't express, and MagicDNS forwards the rest upstream. A later server routed through a link gets the search
domains.

## rtnetlink in unixd

What unixd answers, from ONET 5:

- RTM_GETLINK, RTM_GETADDR dumps and gets: every link and IPv4/IPv6 address.
- RTM_NEWLINK on a TUN link: up, down, MTU. RTM_NEWADDR, RTM_DELADDR: ONET 5 opcodes 3 and 4.
- RTM_NEWROUTE (create, replace), RTM_DELROUTE on a TUN link: opcodes 5 and 6. Main table only.
- RTM_GETROUTE dumps: the routes ONET 5 added. RTM_GETRULE, RTM_NEWRULE: EOPNOTSUPP.
- Binding to RTNLGRP_LINK, RTNLGRP_IPV4_IFADDR or RTNLGRP_IPV4_ROUTE succeeds; change notices for what the socket's
  own process changed are sent to it, which is what tailscaled's monitor waits for.

`/dev/net/tun`: open, then TUNSETIFF with IFF_TUN and IFF_NO_PI makes the ONET 4 link of that name (MTU 1280 until
RTM_NEWLINK or SIOCSIFMTU sets another); read returns one IP packet, write sends one. TUNGETIFF reports it.
