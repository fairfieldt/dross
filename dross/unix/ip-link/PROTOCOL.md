# OIPL v1

Every message starts with eight bytes: ASCII `OIPL`, version `u16` equal to 1,
and opcode `u16`, all numeric fields little-endian. No attachments are permitted;
close received attachments and fail the link on a protocol violation. All reserved
fields must be zero, message lengths exact, and unknown versions/opcodes rejected.

| Opcode | Direction | Body after the header |
| --- | --- | --- |
| 1, Info | Driver to netd, once and first | MTU `u32`, family mask `u8`, up `u8`, reserved `u16`, generation `u64` |
| 2, Packet | Either direction | Generation `u64`, family `u8` (4 or 6), seven reserved bytes, exactly one IP packet |
| 3, Link | Driver to netd | Generation `u64`, up `u8`, seven reserved bytes |
| 4, Coalesced | TUN driver to netd | Generation `u64`, family `u8`, a reserved byte, segment size `u16` (nonzero), four reserved bytes, exactly one TCP packet |

Info and Link are exactly 24 bytes. Packet has a 24-byte header including
metadata. The family mask uses bit 0 for IPv4 and bit 1 for IPv6; at least one
must be set and no other bits may be set. `up` is exactly 0 or 1.

The MTU counts IP bytes, excluding OIPL and modem framing. Accept
576 through 2000 bytes, matching the engine's present supported MTU range;
require at least 1280 when IPv6 is advertised. The maximum message size is
therefore 2024 bytes, except Coalesced. Unsupported MTUs fail startup rather than being silently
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

Coalesced carries what Linux's GRO makes: one IPv4 or IPv6 TCP packet joined from
consecutive segments of one stream, each of the segment size but the last, which
may be shorter, with one copy of the headers and the lengths and checksums of the
whole. It may exceed the MTU, up to the IP length limit and the channel's message
size (a message of at most 65,536 bytes). netd's TCP takes it as one segment, and
acknowledges it once. Only the TUN driver in unixd sends it, to cut what it was
written as a GSO super-packet into as few messages as fit; a modem link's driver
sending one is a protocol error. The segment size must be below the MTU.

No checksum offloads, shared-memory buffers or packet acknowledgments are
introduced. Both endpoints supply complete packets with valid checksums.
Successful channel submission means local acceptance, not network delivery.


The kernel permits 65,536 bytes and 64 attachments per channel message
(`dross/abi/src/lib.rs`, `MSG_BYTES` and `MSG_HANDLES`). OIPL's 2,024-byte
maximum fits, as does a Coalesced message of up to the 65,536 bytes; its attachment limit remains zero. Both queues and channel
submission are bounded; the kernel channel has 256 message slots.

Run `python3 tests/check.py` for the independent Python/Rust codec comparison
and `cargo test -p oscar-ip-link` from the Unix workspace for sequencing checks.
