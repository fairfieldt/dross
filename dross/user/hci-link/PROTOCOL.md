# HCI link v1

HCI packets between a Bluetooth controller's transport driver and the Bluetooth host, `btd`
(`user/btd`). The driver owns the controller's bus function (on USB, usbd owns the device and its
endpoints: the H:2 transport of the Bluetooth Core Specification, Vol 4 Part B); the host owns
everything HCI means. A native dross channel carries one message per datagram, with no handles. Each
end is a capability for one controller slot; init wires it (`@hci=...` on both lines).

Every message starts with an 8-byte header:

| Offset | Bytes | Value |
| --- | --- | --- |
| 0 | 4 | ASCII `BHCI` |
| 4 | 2 | Little-endian version 1 |
| 6 | 2 | Little-endian opcode |

**Info** (opcode 1), driver to host, exactly 16 bytes: a controller arrived (or is there when asked)
and is ready for HCI. Every Info starts a new controller session: whatever the host knew of an
earlier one is void, and its first command should be HCI_Reset.

| Offset | Bytes | Value |
| --- | --- | --- |
| 8 | 2 | Little-endian vendor ID (USB idVendor) |
| 10 | 2 | Little-endian product ID (USB idProduct) |
| 12 | 2 | Little-endian release (USB bcdDevice) |
| 14 | 1 | Bus: 1 USB |
| 15 | 1 | Speed: 0 unknown, 1 low, 2 full, 3 high, 4 super |

**Packet** (opcode 2), either way: one whole HCI packet, after a one-byte packet indicator as the UART
transport has it (Vol 4 Part A §2): 1 command (host to driver only), 2 ACL data, 4 event (driver to
host only). The packet follows with no transport framing: a command's opcode and parameter length, an
event's code and length, an ACL packet's handle and length. Its own length field must match the bytes
that follow. At most 1 + 4 + 1024 bytes after the header. Synchronous (SCO, 3) and ISO packets are not
carried in v1.

**Gone** (opcode 3), driver to host, exactly 8 bytes: the controller left (unplugged, powered off) or
the driver stopped. Nothing the host sends before the next Info reaches a controller.

**Query** (opcode 4), host to driver, exactly 8 bytes: the host has (re)started and asks what is
there. The driver answers Info if a controller is set up, else Gone.

The driver reassembles events and ACL packets from the USB transfers (an interrupt endpoint's
packets carry events in pieces of its packet size; the bulk endpoint's ACL data is a stream) and
sends each whole one. It sends a command as the class request on the default pipe (bmRequestType
0x20, bRequest 0, wValue 0, wIndex 0, wLength the command's size) and ACL data on the bulk OUT
endpoint. Flow control is HCI's own: the host never has more commands or ACL packets out than the
controller's credits allow, and the driver queues what arrives in order. A driver may drop a packet
it cannot queue (it says so in its log); the host's command timeouts cover a lost command.

The codec rejects unknown versions or opcodes, wrong lengths, an unknown indicator and a packet whose
own length field disagrees with its bytes. Constants are in `protocol/schema.def` (`HCI_LINK`).
