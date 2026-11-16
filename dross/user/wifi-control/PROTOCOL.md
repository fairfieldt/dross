# Wi-Fi control v1

WFCT uses the existing 32-byte OSCP header: protocol `0x54434657`, major 1,
nonzero request/reply ID, zero flags and zero attached handles. All integers are
little endian. Unknown major/flags/operations return Unsupported; malformed
lengths, reserved fields or extra handles return Malformed. Replies must match
the request ID and ordinal. Errors contain only the existing OSCP status i32;
successful replies start with status 0 and the body below. A connection selects
one admitted radio; there is no global device-name lookup in this protocol.
Defined errors are Unsupported, Denied, Unavailable, Limit, Malformed, BadState,
TimedOut and WouldBlock, using the existing OSCP values. An Unsupported reply
can echo an unknown ordinal; unknown-ordinal success is never accepted.

| Operation | Request body | Successful reply |
| --- | --- | --- |
| Describe (0) | empty | Description |
| Status (1) | empty | Status |
| Scan (2) | generation u64, cursor u16, reserved 6 zero bytes | Scan page |
| Join (3) | saved ProfileId u64, nonzero | Status |
| Disconnect (4) | empty | Status |
| SetRadio (5) | enabled u8 (0/1), reserved 3 zero bytes | Status |
| SaveNetwork (6) | security u8 (Open=1, WPA2-personal-CCMP=2), SSID length u8, passphrase length u8, reserved u8=0, SSID[32], passphrase[128] (unused bytes zero) | ProfileId u64 |
| ListNetworks (7) | empty | count u16, reserved 6 zero bytes, count × 48-byte entries |
| ForgetNetwork (8) | ProfileId u64 | empty |

SaveNetwork and ForgetNetwork need the management connection. Saving a network
whose SSID is already saved replaces it (unless it is the joined one). A list
entry is ProfileId u64, security u8, SSID length u8, reserved 6 zero bytes,
SSID[32]; no reply ever carries a passphrase. The Wi-Fi owner keeps saved
networks in fsd's private `wifi` store on the device (`store.rs` is the file,
`owner.rs` reads and writes it and picks the next network to join; every owner
uses it). Networks are saved through this protocol only: from Settings, or
from a shell with the `wifi` command (`unix/probe/wifi.c`, `/dev/wifi`, which
asks the user once). No image carries a network. Tests save theirs with
`desktop/tools/wifi-test-network.py`, from `~/.config/dross/wifi-test-networks.conf`.

Services offer this protocol through the broker as `wifi/control`; a client
gets it with a rule `wifi/control:wifi`. `client.rs` is a blocking client,
`server.rs` the non-blocking service loop, and `fake.rs` a backend with fixed
networks. `wifi-fake` serves it in VMs and `wifi-control-check` exercises every
operation:

```
channel wifiadmin
channel wifiview
broker @wifiadmin=admin/wifi @wifiview=view/check %rules/check=wifi/control:wifi
native wifi-fake @wifiadmin=services
native-check wifi-control-check 0 @wifiview=view
```

Admission, rather than a packet bit, grants either ObserveAndScan or
ManageProfilesAndRadio. Observers may describe, read status and scan. Join,
disconnect and radio changes require the management connection. The shared
service owns the private profile grant; public Join contains no SSID/password,
PMK, Memory or profile-creation operation. Trusted provisioning installs a
bounded profile owner and returns its opaque non-reused ID. Up to 16 profiles
are retained; secrets have no Debug/Clone and are erased on retirement. There is
no secret-read operation. Profiles initially express open or WPA2 personal CCMP;
this does not assert that a particular radio/firmware supports either.

Description is 12 bytes: backend u8 (RTL8822CE=1, Apple brcmfmac=2, Qualcomm WCN3990=3), readiness
u8 (Unavailable=0, Ready=1, Uncertain=2), reserved u16=0, actual operations u32
(scan=1, join=2, disconnect=4, set-radio=8), actual security u32 (open=1,
WPA2-personal-CCMP=2). These are admitted backend observations, never a list of
compiled implementations. An unavailable/unqualified backend cannot claim Ready.

Status is 64 bytes: radio u8 (Unknown=0, Off=1, On=2), link u8 (Down=0,
Associating=1, Authenticating=2, Authorized=3, Unknown=4), scan state u8
(Idle=0, Running=1, Complete=2, Failed=3), presence flags u8 (profile=1,
BSSID=2, frequency=4, signal=8), ProfileId u64, scan generation u64, BSSID[6],
frequency MHz u16, signal dBm i16, SSID length u8, reserved u8=0, SSID[32].
Absent optional fields and unused SSID bytes are zero. Authorized requires an
actual controlled-port proof, radio On and a unicast BSSID; successful command
submission/association alone is insufficient. No secret appears in status.

Scan generation 0/cursor 0 starts a scan; nonzero generation reads an existing
snapshot. Cursors are below 256, pages contain at most 32 entries and the backend
keeps at most 256 entries in each bounded snapshot. A stale/failed generation
returns BadState rather than silently starting another scan. The reply starts
with generation u64 (nonzero), scan state u8, reserved u8=0, next cursor u16
(`0xffff` means no further entries currently), entry count u16, reserved u16=0.
Each 48-byte entry contains BSSID[6], SSID length u8, security u8 (Unknown=0,
Open=1, WPA2-personal-CCMP=2, OtherProtected=3), frequency MHz u16, signal dBm
i16, SSID[32], reserved[4]=0. A Running page with no next cursor is still running;
read Status/the same generation again. Scan acceptance does not imply completion.

OETH remains the Ethernet packet data plane. Its link stays down and packet
forwarding stays closed until the backend proves authorization. Ordinary network
clients receive neither this management connection nor the profile grant.

This crate provides a codec, profile custody and required backend interface. It
does not yet supply a native control-service process, directory provider or a
physical radio backend; those must use this contract rather than another API.
