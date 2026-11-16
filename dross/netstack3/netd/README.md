# Native Netstack3 service

`oscar-netd` builds the native `unix-netd` executable. One Netstack3 engine
serves both the private ONET v1 adapter used by Unix sockets and the native TCP
capability protocols for TCP, datagrams and resolver jobs. TCP, UDP, ARP, NDP,
timers, routing and socket buffers run in this
process. The service receives Ethernet frames or complete IP packets from a driver.
It receives no PCI or system resource.

The required bootstrap handle is `ready`, with at most one of `ethernet` or `ip-link`.
With neither transport, or when an Ethernet driver closes before sending its initial
OETH information, the service retains IPv4 and IPv6 loopback sockets. The backing
external device has no address, route or transport authority and stays down.
Malformed OETH and a timed-out initial driver still fail; loss of an initialized
transport still stops the service. This covers a Deck booted without its dock.
Optional `service`
is the private ONET connection from the kernel. Optional `native/connect`,
`native/listen` and `native/network` grant native CONNECT, LISTEN or both.
`native/network` continues to grant CONNECT|LISTEN only. `native/datagram`
grants datagram creation; each serves one client. `services`, an admin connection to the service broker, registers
`net/connect`, `net/listen`, `net/network` and `net/datagram` for any number of clients; `native/resolver` grants lookup through the explicitly
configured DNS server. At least one service or factory grant is required. There is no global lookup
path. `ip`, `prefix` and `gateway` select IPv4 configuration. The default is
10.0.2.15/24 with gateway 10.0.2.2; an explicit IP has no default gateway unless
one is supplied. A native-only instance does not need Unix registration.

IPv6 uses `::1`, a MAC-derived link-local address, and optional static `ip6`,
`prefix6` (default 64), and `gateway6`. Ethernet MTU must be at least 1280. DAD
runs before READY with a five-second bound when the link is up. A link-down
startup still permits local traffic; link-up runs DAD through the normal packet
and timer loop. Scope 1 names the external link and scope 2 names loopback. IPv4 and IPv6
sockets are separate; IPv4-mapped IPv6 addresses are unsupported. This is manual
configuration, without router advertisements or SLAAC.

A resolver grant requires `dns-server`, an IPv4 or IPv6 literal. `dns-port`
defaults to 53; `dns-scope` supplies an IPv6 link-local zone. There is no ambient
resolver or default DNS server. Lookup returns a fresh query channel immediately.
COLLECT is nonblocking and preserves the original answer expiry. CANCEL stops
query I/O and retains a Canceled result until the control channel closes.

Native factories return fresh stream or listener channels. Each channel keeps
its logical rights independently of its transport rights. Accepted stream
rights cannot exceed the listener's grant. Native requests use the common
32-byte framing and the shared `rt::protocol::network` decoder. Inline I/O is
limited to 16,384 bytes; READ distinguishes data, EOF and WouldBlock. Channel loss
is a service failure. A write reply confirms entry into the local TCP send
queue. Clients do not replay a write after an uncertain reply.

The loop waits on one-shot kernel event subscriptions. It requests WRITABLE
only while a reply, Ethernet frame or observer event is pending. Otherwise it
waits for input, peer closure or the engine's actual TCP/connect deadlines.
Readiness is refreshed, for the sockets they reached, after frames, requests and timers, including before a
request consumes readable data. One observer registration per object has at
most one service-owned pending event; older events may remain in the kernel's
bounded channel queue. Observer channel type and WAIT authority are validated before ACK; invalid
reverse messages or later read/write failures retire only that watch.

There are 1024 engine socket slots, including listener backlog reservations and
closing sockets; backlog is 1–128, and each TCP ring holds 32 KiB, so an open TCP
socket takes 64 KiB when it is created. The daemon keeps at most 1024 socket
channels, four network factories, one resolver factory and 32 queued Ethernet
frames. Up to 64 query channels retain pending or terminal DNS jobs; their
UDP/TCP transport sockets share the same engine slots. Reply
storage and fresh endpoint registrations are prepared before destructive
reads or accepts. Capacity exhaustion reports native NoResources and Unix
ENOBUFS. Closing an established stream permits up to five seconds of FIN cleanup,
then forces removal; one that reaches TIME_WAIT leaves at once, as all it has sent is
acknowledged. A pending connection is aborted immediately. Link loss stops affected Ethernet connections
while preserving loopback traffic. Important driver events and unexpected
attachments are handled explicitly.

The upstream core still has infallible allocation paths. Core allocation or
binding bookkeeping exhaustion can stop this worker, closing its channels;
this is not a total graceful-OOM guarantee. The private ONET v1 adapter supplies
IPv4/TCP, and ONET v2 supplies IPv4/UDP. Native UDP sends one complete packet, including empty packets; receive
returns original/copied lengths, truncation, source, destination and interface.
Receive truncation consumes the whole packet. Each socket holds at most 16
packets/32 KiB. Outbound fragmentation and incoming fragment reassembly are
unsupported. Oversize sends report MessageTooLarge.

DNS supports A and AAAA, validated source/question/ID, up to eight CNAME links,
minimum absolute TTL expiry, bounded UDP retries and TCP fallback after a
truncated reply. The original deadline is capped at ten seconds. There is no
cache. Shared-memory I/O, forwarding and administration remain separate work.

`native-net-test` exercises factory isolation, connecting objects, observer
rearm/cancel and receiver replacement, 96 KiB + 17 exact binary bytes, empty-live
WouldBlock, half-close/EOF, reply-after-FIN, rights attenuation and rejection of
an observer sink without WAIT authority. It additionally exercises IPv4/IPv6
UDP boundaries, zero packets, truncation, metadata, rights and MTU limits;
IPv6 TCP; DNS A/AAAA, unordered and followup CNAME TTLs, foreign source/name/ID,
TCP fallback with split framing, negative answers, cancellation and deadlines, plus the retained-job
admission limit and reclamation after capability closure. The Unix suite also starts a second
instance with native factories and a fake OETH link only, without a legacy
service, PCI or system handle, then checks link-close cleanup.

The same fixture has an explicit `mode=external` for a finite physical-peer
proof. It takes only `connect`, `datagram` and `resolver` grants, plus trusted
`peer4`/`peer6` and optional `peer-udp-port`/`peer-tcp-port` values. It checks TCP
binary echo and half-close, UDP packet/empty-packet echo and source metadata,
and DNS A/AAAA with UDP-to-TCP fallback. This mode is an acceptance tool;
applications use the same native APIs without test configuration.

QEMU SMP 1 and SMP 4 passed the full native-only and Unix/OpenSSH suites.
On enlight (MacPro6,1, 24 CPUs), 96 native checks, the native fixture, 49 Unix
probes and the complete SSH suite passed. The 8 MiB functional sample measured
2.28 MiB/s upload and 10.79 MiB/s download; this is not a controlled performance
comparison. A separate boot used the same binaries to verify physical IPv4/IPv6
TCP and UDP with an independent Linux peer, plus A/AAAA DNS over IPv6 UDP and
UDP-truncation fallback to IPv6 TCP. Exact sources, images and transcripts are
archived at `results/dross/enlight-netstack3-dualstack-20261103/` outside this branch.
No GPU workload ran. See the parent validation record for limits and cleanup.

[`build-netd.py`](../build-netd.py) stages both binaries into the Unix suite's
native output. See [native networking](../../NETWORKING.md) and
[service protocols](../../protocol/README.md) for the public contracts.

## OIPL bootstrap

`ip-link` is an [OIPL v1](../../unix/ip-link/PROTOCOL.md) channel. Info must
arrive within 15 seconds. Supply `ip`, `ip6`, or both, matching Info's families.
The addresses are provider-assigned hosts; prefixes, if supplied, must be 32
and 128 respectively. Gateways are rejected. Defaults route directly through
the link. There is no implicit IPv4 address or MAC-derived IPv6 address.
DNS configuration and application capability protocols are unchanged.

The adapter holds at most 32 outbound packets, services at most 32 inbound
messages per dispatch, and subscribes to WRITABLE only for queued usable output.
Link generations clear queues and retire external flows even across up-to-up
transitions. Stale RX is counted and dropped; future generations, duplicate
Link events, repeated Info, bad envelopes and attachments fail the worker.
Malformed IP packets are counted drops. READY also permits a down link.
Peer closure requires a fresh service and fresh capabilities.

## A second Ethernet link

Optional `ethernet2` is a second OETH channel beside `ethernet`, such as Wi-Fi beside
wired. It carries IPv4 only, with its own settings: `ip2`, `prefix2` (default 24),
`gateway2`, `dhcp2` and `dns-server2`. It needs exactly one of `ip2` or `dhcp2 1`; it
has no default address. `ethernet2` cannot be combined with `ip-link`, and its settings
without it are rejected. `dhcp-renew-s` applies to both links.

`hostname NAME` applies to both links too: their DHCP requests carry NAME (option 12), so
the network's DHCP server can name the machine. With `router 0`, the first link's DHCP
lease gives it an address and a subnet but no router, and `gateway` is ignored, so the
default route leaves by the second link.

Its driver may send Info at any time, or never: the service starts without waiting for
it and adds the link when Info arrives. If that driver closes or misbehaves, the link
is stopped and logged and the first link carries on. If the `ethernet` driver closes
before its Info (no wired NIC), the service starts with loopback only and the second
link alone carries external traffic.

Each link has its own ARP, transmit queue, link state and DHCP client. The default
route leaves by the first link that is up and has an address and a router, so the
first link is preferred and the second takes over while it is down. Each link also
has a routing table chosen by source address, so an existing connection keeps leaving
by the link whose address it uses after the default moves. A link going down stops
only connections from its address. While no link is up, the first link keeps its
routes, as a single link always has.

DNS lookups go to the preferred link's `dns-server` (`dns-server2` for the second),
else to the first DNS server in its DHCP lease, else to the other link's. A lookup
already under way keeps its server. With a resolver grant, `dns-server` is required
only when no link uses DHCP or has `dns-server2`. A graph with only `ethernet` behaves
as before, except that DHCP now asks for DNS servers and uses the lease's when
`dns-server` is not set.

### Adapter discovery

Network service readiness means local sockets and service endpoints are available; it does not require a NIC,
a carrier, DHCP or DNS. Both Ethernet channels are observed without waiting for an initial Info message.
Each valid adapter is attached when it appears; the absent first adapter no longer prevents the second one
from running. Losing an adapter closes that link's flows while loopback and other links continue.
The engine's private offline backing device is omitted from interface listings until real hardware appears.
Malformed initial OETH remains an admission error.

`aarch64/test-virtio.py offline-adapters silent-wired wifi-only two-links late-wired` covers silent channels, an absent
adapter, late discovery, local IPv4/IPv6 sockets, DNS, and link loss/recovery.
