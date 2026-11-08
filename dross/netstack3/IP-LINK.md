# Proposal: IP links beneath Netstack3

Status: implemented on `codex/ip-link`, 2026-11-07. The sections below preserve
the proposal and acceptance contract. See VALIDATION.md for measured VM evidence;
no phone, modem or hardware acceptance is claimed.

Add a bounded raw-IP driver channel and connect it to Netstack3's existing
pure-IP device type. A service instance can use Ethernet or an IP link without
changing application TCP, UDP, DNS or TLS interfaces. This prepares the network
stack for cellular data and provides a usable boundary for future tunnel drivers.
The first acceptance workload runs entirely in QEMU, without a phone or modem.

## Existing support

- [OETH v1](../unix/ethernet/PROTOCOL.md) transports Ethernet frames. Its MAC,
  frame lengths and fixed 1500-byte MTU are Ethernet-specific.
- [The engine](engine/README.md) constructs one Ethernet device plus loopback.
  Configuration, routes, IPv6 scope, ingress validation and link-loss handling
  assume that external device is Ethernet.
- [Production bindings](native/src/lib.rs) already declare `PureIpDeviceState`
  and implement `send_ip_packet`, but that callback always returns `NoBuffers`.
  The outbound queue currently contains untyped Ethernet frame bytes.
- [netd](netd/README.md) requires an `ethernet` capability and uses a bounded
  OETH adapter. Native clients and the private Unix adapter share its engine.
- Addresses, routes and DNS are supplied at startup. General network
  administration, DHCP and RA/SLAAC configuration remain separate work.

The pinned upstream core already implements pure-IP devices, packet receive,
transmit and MTU configuration. Use those APIs rather than wrapping IP packets
in synthetic Ethernet headers or implementing another IP stack. Preserve the
upstream pin unless implementation uncovers a specific blocker.

## Scope and decisions

The first implementation supports one external link per engine, either Ethernet
or raw IP, together with loopback. It supports IPv4-only, IPv6-only and dual-stack
IP links with explicit startup configuration. IPv6-only operation must not require
a dummy IPv4 address or MAC.

Keep OETH v1 and existing driver boot configurations working unchanged. Add a
separate `ip-link` bootstrap capability; require exactly one of `ethernet` and
`ip-link`. Reject both or neither before publishing network factories. There is
no runtime backend switch and no application-visible transport selector.

One IP-link endpoint represents one logical connection, such as an Internet
bearer. A future modem driver owns QMI, IPA, QMAP framing, multiplexing,
aggregation and hardware flow control. It delivers individual IP packets here.
The link protocol contains no APN, SIM, radio technology or carrier fields.

Multiple simultaneous external interfaces, Wi-Fi preference/fallback, live
address/route/DNS changes, modem support, tethering/NAT and IMS routing are out
of scope. An IMS bearer must not become an application Internet route merely
because its driver can speak this protocol.

## Driver protocol: OIPL v1

Define the exact codec and protocol document under `dross/unix/ip-link/`, alongside
the Ethernet transport. This is a driver datagram protocol like OETH, separate
from the common application RPC framing. The proposed wire layout follows.

Every message starts with eight bytes: ASCII `OIPL`, version `u16` equal to 1,
and opcode `u16`, all numeric fields little-endian. No attachments are permitted;
close received attachments and fail the link on a protocol violation. All reserved
fields must be zero, message lengths exact, and unknown versions/opcodes rejected.

| Opcode | Direction | Body after the header |
| --- | --- | --- |
| 1, Info | Driver to netd, once and first | MTU `u32`, family mask `u8`, up `u8`, reserved `u16`, generation `u64` |
| 2, Packet | Either direction | Generation `u64`, family `u8` (4 or 6), seven reserved bytes, exactly one IP packet |
| 3, Link | Driver to netd | Generation `u64`, up `u8`, seven reserved bytes |

Info and Link are exactly 24 bytes. Packet has a 24-byte header including
metadata. The family mask uses bit 0 for IPv4 and bit 1 for IPv6; at least one
must be set and no other bits may be set. `up` is exactly 0 or 1.

The MTU counts IP bytes, excluding OIPL and modem framing. Initially accept
576 through 2000 bytes, matching the engine's present supported MTU range;
require at least 1280 when IPv6 is advertised. The maximum message size is
therefore 2024 bytes. Unsupported MTUs fail startup rather than being silently
clamped. These are implementation bounds, not cellular hardware limits.

MTU and supported families are immutable for this endpoint in v1. Link events
describe availability of the same configured connection. Changed addresses,
families or negotiated MTU require a new endpoint and freshly configured service
instance. This deliberately leaves live bearer reconfiguration to a later admin
proposal; it is not a complete cellular connection manager.

Generation is nonzero. Each Link event must strictly increase it; wrap requires
a new endpoint. Packets carry the generation current when submitted. On a Link
event, netd discards queued external output and updates the engine before accepting
new-generation packets. The driver likewise drops queued output from an older
generation before transmitting on the replacement link. An old-generation packet
is dropped and counted; a future-generation packet is a protocol error. This
prevents packets waiting in a channel from crossing a down/up transition.
Duplicate Link events are errors, not state changes.

Packets received while down are dropped. Generation does not retract a packet
already handed to the hardware, and no delivery guarantee is implied.

The family metadata must agree with the IP version nibble and the advertised
families. IPv4 total length and IPv6 payload length must match the packet exactly;
there is no Ethernet padding, concatenation or jumbogram support. Enforce MTU
and structural bounds before allocating. Retain existing fragment rejection and
bounded IPv6 extension parsing; Netstack3 remains responsible for transport
validation and IP protocol processing. Malformed IP input is a counted packet
drop, distinct from a malformed OIPL envelope that fails the link.

No checksum offloads, GSO, shared-memory buffers or packet acknowledgments are
introduced. Both endpoints supply complete packets with valid checksums.
Successful channel submission means local acceptance, not network delivery.

## Engine and bindings changes

Introduce an internal external-device enum containing either an Ethernet device
ID or a pure-IP device ID. Keep the common socket logic independent of that enum.
Separate link properties from address/route configuration so raw IP never needs
Ethernet creation properties. Preserve the existing Ethernet constructor as a
compatibility wrapper if that keeps callers simple.

Replace the untyped outbound frame queue with bounded, typed output: Ethernet
frames or IP packets with their address family. Complete `send_ip_packet` using
the same fallible allocation and queue admission policy as Ethernet. A transport
mismatch must fail explicitly, never reinterpret a packet as an Ethernet frame.
Receive IP packets through upstream pure-IP receive APIs.

Retain one shared 64-packet bindings output budget and a 2048-byte allocation
ceiling. Do not allocate a second full queue merely because there are two device
kinds. Preserve existing socket, timer, fragment and conntrack policies.

For a raw-IP link:

- Install explicit local addresses and device routes. A default route sends IP
  packets directly to this link without ARP or a fabricated Ethernet gateway.
  Begin with host addresses (/32 or /128) and explicit default routes; reject
  unsupported Ethernet-style gateway configuration instead of ignoring it.
- Do not generate a MAC-derived IPv6 address or perform Ethernet neighbor
  discovery/DAD. Treat supplied addresses as assigned by the connection provider.
  IPv6 link-local addresses, if needed, must be explicitly configured. Keep the
  current Ethernet IPv6 behavior unchanged.
- Keep interface 1 as the external link and interface 2 as loopback. Existing
  scope and UDP metadata remain meaningful; interface 1 no longer implies
  Ethernet. Preserve IPv4 loopback aliases and self-address delivery for every
  configured family.
- Use the actual link MTU for TCP segmentation and UDP size checks. Share ingress
  IP validation across Ethernet and IP paths without requiring Ethernet offsets.

Link-down retains the current fail-fast behavior: abort external pending and
connected TCP streams with a network error, apply the existing UDP link-loss
semantics, and preserve loopback and listeners. Link-up allows new external
connections; it does not resurrect old TCP streams or replay application writes.
A generation change while up also retires external flows conservatively.

## netd integration and lifetime

Factor transport servicing behind a small internal Ethernet/IP-link enum. Both
adapters expose startup properties, bounded receive/transmit servicing and event
registration. Keep Ethernet diagnostics in its adapter. Do not generalize this
into a pluggable driver framework or expose a new public network factory.

The IP adapter uses at most 32 queued packets, each no larger than its MTU, and
processes at most 32 inbound messages per dispatch. When full, stop draining the
engine's output. On `ShouldWait`, retain the unsent head packet and request
WRITABLE only while usable output remains. Continue dispatching link events,
timers and client requests under output pressure. No unbounded retry loop or
periodic polling is needed. Driver-side queues must also have explicit bounds.

Require Info within the existing bounded startup wait. Validate startup address
families against Info before publishing factories. A down link may still serve
local sockets. READY means the service and its configuration are ready, not that
the Internet is reachable. DNS remains explicitly configured at startup.

Peer closure or an OIPL protocol violation follows the existing Ethernet adapter's
service-failure path: retire the worker and close its capabilities. Clients observe
service loss, not a synthetic TCP EOF. Recreating the service requires new
capabilities and loses connections. Seamless driver restart is not promised.

## Implementation sequence

1. Add the OIPL protocol document, `no_std` codec and codec checks. Freeze its
   bytes with an independent implementation, following the existing network codec
   checks. Confirm message limits against the actual kernel channel limits.
2. Complete pure-IP bindings and engine construction, receive/transmit, routes,
   family-specific configuration, MTU validation and link-loss behavior. Exercise
   two real engine instances connected by deterministic raw-IP packet queues.
3. Add the netd transport adapter and bootstrap selection. Run two native netd
   instances through a finite fixture that forwards OIPL packets and controls
   link generations; no Unix socket service or hardware authority is required.
4. Run the existing Ethernet native, Unix/OpenSSH and codec regressions. Update
   engine/netd documentation, NETWORKING.md and VALIDATION.md only to describe
   behavior actually accepted. Retain commands, source hashes and results under
   repository-root `results/`, with regenerable binaries under `target/`.

## Acceptance

The change is complete when the following checks pass, not merely when the
pure-IP callback compiles.

| Area | Required evidence |
| --- | --- |
| Codec | Exact bytes, truncation, oversized messages, reserved fields, invalid families/booleans, unexpected handles, Info ordering and generation errors |
| Engine | Real raw-IP TCP/UDP in IPv4-only, IPv6-only and dual-stack configurations; no Ethernet headers or neighbor-resolution dependency |
| Data integrity | Exact binary data beyond the TCP ring size, partial I/O, wrap, half-close/EOF, empty UDP, truncation and source/destination/interface metadata |
| Loss and time | Dropped SYN and data recovery through deterministic timers; bounded cancellation and teardown |
| MTU | At least 1280 and 1500; largest permitted UDP payload and one byte over; TCP packet sizes; malformed/fragmented packet rejection |
| Lifecycle | Down startup, external failure with working loopback, up with new connections, stale queued TX/RX rejection across transitions, peer closure and protocol failure |
| Pressure | Full outbound channel plus a Link event, bounded queues, continued timer/client dispatch and no idle WRITABLE spin |
| Service | Native TCP/UDP and A/AAAA DNS with UDP-to-TCP fallback over OIPL; unchanged capability isolation and readiness contracts |
| Compatibility | Existing OETH native and Unix/OpenSSH suites pass on QEMU SMP 1 and SMP 4; existing codec checks pass |

An optional independent Linux TUN peer would add interoperability evidence after
the native fixture passes, but is not necessary to establish this boundary. Any
network listeners used by a fixture must bind the machine's tailnet address.
This work makes no phone-hardware, cellular-throughput or performance-improvement
claim. Actual SDM845 transport, firmware, connection negotiation and suspend
acceptance remain prerequisites for cellular data on the 6T.
