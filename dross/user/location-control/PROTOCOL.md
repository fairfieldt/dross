# Location control v1

How an app turns the GNSS receiver on and off and reads how it is doing. The
owner (on the OnePlus 6: the modem service, which starts the modem and runs
the QMI LOC session) implements `service::Backend` and runs `server::Server`,
registered with the broker as `location/control`.

LOCT uses the 32-byte OSCP header: protocol `0x54434f4c`, major 1, nonzero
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
| Start (2) | empty | Status |
| Stop (3) | empty | Status |

No operation blocks. Start begins a session and returns at once; the modem
start-up, the search and a fix show in Status. Start while a session runs, or
Stop while none does, is not an error: it returns Status. Stop ends the
session; the modem itself stays up until the device restarts.

No position, address or identifier crosses this channel. A later version may
add a position operation behind its own permission.

**Description**, 8 bytes: backend u8 (2 Qualcomm modem, 255 fake), readiness
u8 (0 unavailable, 1 ready), 6 zero bytes.

**Status**, 16 bytes:

| Offset | Field |
| --- | --- |
| 0 | state u8: 0 off, 1 starting (modem start-up), 2 searching, 3 fix, 4 failed |
| 1 | fix u8: 1 while the latest report has a fix, else 0 |
| 2 | in view u8: satellites the receiver lists as in view |
| 3 | heard u8: satellites with a signal in the last 3 s |
| 4 | best signal u8: strongest C/N0 this session, dB-Hz (0: none) |
| 5 | 3 zero bytes |
| 8 | since start u32: ms since the session's Start (0 when off) |
| 12 | first fix u32: ms from Start to the first fix (`0xffffffff`: none yet) |

Fix is 1 only in state 3. A failed session (4) keeps its counts until the next
Start.
