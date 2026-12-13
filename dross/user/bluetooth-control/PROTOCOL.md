# Bluetooth control v1

One protocol for Bluetooth on every dross machine. The controller's transport
and firmware differ per platform (BCM4387 rings over PCIe on the M2 Air,
WCN3990 over a UART on the SDM845 phones); the host stack (`driver/bt-host`)
and this service are shared. A platform's Bluetooth owner implements
`service::Backend` and runs `server::Server`.

BTCT uses the 32-byte OSCP header: protocol `0x54435442`, major 1, nonzero
request/reply ID, zero flags and no attached handles. Integers are little
endian. Unknown operations return Unsupported; wrong lengths, nonzero reserved
bytes or attached handles return Malformed. A reply matches its request's ID
and ordinal. An error reply holds only the OSCP status i32 (Unsupported,
Denied, Unavailable, Limit, Malformed, BadState, TimedOut, WouldBlock); a
successful one starts with status 0 and then the body below. Constants are in
`protocol/schema.def`.

| Operation | Request body | Successful reply |
| --- | --- | --- |
| Describe (0) | empty | Description |
| Status (1) | empty | Status |
| Discover (2) | generation u64, cursor u16, 6 zero bytes | Discovery page |
| Pair (3) | DeviceId | Pairing |
| Pairing (4) | empty | Pairing |
| Confirm (5) | accept u8 (0/1), 3 zero bytes | Pairing |
| Connect (6) | DeviceId | Status |
| Disconnect (7) | DeviceId | Status |
| SetPower (8) | on u8 (0/1), 3 zero bytes | Status |
| ListDevices (9) | empty | count u16, 6 zero bytes, count × Device (paired devices, at most 16) |
| Forget (10) | DeviceId | empty |

No operation blocks. Pair, Connect, Disconnect, SetPower and Discover start
something and return; progress shows in Status, Pairing and the device flags.
No key, PIN or link key ever crosses this channel: bonds stay with the owner.

**DeviceId**, 8 bytes: address[6] (least significant byte first), address type
u8 (LE: 0 public, 1 random, 2 and 3 resolved identities; BR/EDR: 0), transport
u8 (1 LE, 2 BR/EDR).

**Device**, 64 bytes: DeviceId, flags u8 (1 connectable, 2 input device,
4 paired, 8 connected, 16 reconnects: a paired keyboard or mouse that connects
again by itself whenever it comes back, until a Disconnect; Connect undoes that), signal i8 dBm (127 when not heard), GAP appearance u16,
class of device u32 (top byte 0), name length u8, 3 zero bytes, name[44] UTF-8
(cut at a character boundary, unused bytes zero).

**Description**, 12 bytes: backend u8 (1 Apple BCM4387, 2 Qualcomm WCN3990,
3 USB HCI over usbd, 255 fake), readiness u8 (0 unavailable, 1 ready), 2 zero bytes, operations u32
(1 discover, 2 pair, 4 connect, 8 power), transports u32 (1 LE, 2 BR/EDR). It
says what works now on this controller, so a host that cannot pair yet leaves
that bit clear.

**Status**, 24 bytes: power u8 (0 unknown, 1 off, 2 on), discovery state u8
(0 idle, 1 running, 2 complete, 3 failed), pairing state u8, flags u8 (1 own
address present), newest discovery generation u64, own public address[6],
paired count u8, connected count u8, 4 zero bytes.

**Discovery page**: generation u64 (nonzero), state u8, zero u8, next cursor
u16 (`0xffff`: nothing further yet), count u16 (at most 16), 2 zero bytes, then
count × Device. Generation 0 with cursor 0 starts a discovery, or joins the one
running, and returns its first page. A nonzero generation reads that
discovery; an older one returns BadState. While the state is Running, read the
same generation again. A discovery keeps at most 256 devices. It connects to
nothing.

**Pairing**, 16 bytes: state u8 (0 idle, 1 in progress, 2 display passkey: the
user types it on the device being paired, 3 confirm passkey: both sides show it
and Confirm answers, 4 paired, 5 failed), flags u8 (1 device present, 2 passkey
present), 2 zero bytes, passkey u32 (0 to 999999), DeviceId. One pairing runs
at a time; Pair during another returns WouldBlock. Confirm(0) cancels.

Admission, not a packet field, decides what a connection may do. Observers may
Describe, read Status and list paired devices. Discovery returns other
people's device addresses and names, so it needs the management connection, as
do pairing, connections, power and Forget. The broker offers the service as
`bluetooth/control`; a client gets it with a rule `bluetooth/control:bluetooth`.

`client.rs` is a blocking client, `server.rs` the non-blocking service loop,
`fake.rs` a backend with fixed devices. `bluetooth-fake` serves it in VMs and
`bluetooth-control-check` exercises it (`%mode=read` on real hardware: it
pairs with and connects to nothing; `%mode=counts` where the radio may only
receive, `counts.rs`: power on, one discovery, power off, the refusals of a
backend that cannot pair or connect, and counts and signal strength only,
never an address or a name). From a shell, `bluetooth-scan` (`unix/probe/bluetooth-scan.c`) opens
`/dev/bluetooth`, which asks the user through the launcher, runs one discovery
and prints counts only. `server::answer` is the server's reply to one
request, for host tests that go through the codec without a broker.

```
channel btadmin
channel btview
broker @btadmin=admin/bluetooth @btview=view/check %rules/check=bluetooth/control:bluetooth
native bluetooth-fake @btadmin=services
native-check bluetooth-control-check 0 @btview=view
```
