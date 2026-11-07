# Retained USB controller cycle

The private `power` channel uses the existing `UPM1` commands. A successful
controller cycle is not proof of working devices: input and Ethernet need
separate checks after acknowledgement. Internal-controller cycles passed on
the Deck through boot 61. The dock-controller cycle in boot 62 acknowledged
restore but its CDC-ECM notification endpoint failed immediately afterward;
the network channel closed and native SSH did not become available. Native
boot 69 accepted dock recovery with the retained network channel and exact
8 MiB SSH transfer; boot 70 independently acknowledged the same controller path
on camera. Internal-controller cycles were accepted in boots 59–61.

CDC-ECM now follows the network-driver lifecycle before the HCD-level suspend:

1. Stop network queueing while retaining its OETH channel, link state, queued
   packets and every DMA allocation.
2. Stop running RX, TX and notification endpoints without the Suspend flag.
   Already stopped endpoints are accepted; halted/error states are rejected.
3. Set each stopped endpoint's dequeue pointer to that ring's current producer
   and cycle. Check command completion and the output-context address before
   retiring old software TD ownership. No ring is reset or reallocated.
4. Consume already-posted ECM completion/cancellation events without refilling
   transfers. Other devices' events remain pending. In-flight canceled TX is
   dropped rather than replayed with uncertain delivery; queued unsent frames
   remain available to the original network peer.
5. Save/restore the controller and root ports using the existing retained path.
   Input transfers retain their existing Suspend/doorbell behavior. ECM is
   excluded from the generic preserved-TD doorbells.
6. After root ports are U0 and a command-ring NOP succeeds, walk the saved hub
   topology parent first. Check downstream port status, explicitly resume U3
   links, clear wake changes, and verify GET_STATUS plus the original device
   descriptor over EP0 before any descendant is accessed. The shared tree
   deadline is 2 s; each control transfer is bounded 500 ms. Probe DMA stays retained
   even when a timeout leaves ownership uncertain.
7. Verify ECM's stopped dequeue contexts and refill fresh RX/notification
   transfers and queued TX.

Software active markers are cleared only after cancellation commands and
readback prove the old TDs cannot access their buffers. A timeout, failed
command or unexpected context keeps the driver paused with all backing
retained. The controller owner disables PCI bus mastering on its existing
failed transition path. No uncertain DMA is declared canceled or freed.

Diagnostics record endpoint ID, completion code, output-context state,
event/active TD and dequeue addresses. After resume, one line each identifies
the first valid RX packet, CDC notification and TX completion. External
Ethernet/SSH traffic remains the acceptance test; the controller acknowledgement
does not assert that a frame was received.

Host checks use the same endpoint-cancellation helper as the native adapter:

```
cd dross
cargo test -p usbd --lib --target-dir ../target/deck-usb-pm
cargo build -p usbd --release --target x86_64-unknown-none \
  --target-dir ../target/deck-usb-pm
```

They cover both producer cycle states, already stopped endpoints, stop/dequeue
timeouts and negative acknowledgements, wrong endpoint state, failed dequeue
readback and invalid target lists. Topology tests also cover nested hubs,
USB2 resume signaling, SuperSpeed U1/U2/U3, malformed parent lists and bounded
failure before child access/refill.

`results/deck-20261104/boot69/native-final-log.txt` records all six EP0 identity
proofs, with SuperSpeed hub 4 ports 2/3 initially in U3 (`status 0x0263`) and then
U0 (`status 0x0203`, link-change 0x0040). The first fresh RX was 554 bytes, followed
by an 8-byte CDC notification and TX completion. The exact 8 MiB SSH roundtrip
and hashes are archived in `boot69/ethernet-after-dock-cycle.json`.
`boot70/camera/` separately records controller acknowledgement and all checks
passing, with no host SSH transfer proof from that run.

`results/deck-20261104/boot79/native-latest-log.txt` records separate pauses of
both controllers around checked ACPI Prepare/Arm/Abort. The original dock peer
then passed an exact 1 MiB SSH upload/download, archived in
`boot79/ethernet-after-acpi-abort.json`. Physical input after that pause remains
a separate acceptance check.

This path does not implement platform S3. Devices leaving while the driver runs are in [HOTPLUG.md](HOTPLUG.md).

Boot88 added a low-speed `04d9:2013` keyboard behind USB2 hub1/port1, becoming
slot2 and shifting the dock Ethernet device to slot7. The saved console in
`results/deck-20261104/boot88/camera/frame-0340.jpg` records a completed STALL
(completion6, output endpoint state2) on that keyboard's standard GET_STATUS
request. The coordinator stopped at `Usb0Resume: Busy`; the dock network
endpoints were never refilled, and TouchResume was not reached. Later window
fixture output does not establish whole-graph or input recovery.

The boot90 diagnostic candidate shares checked completed-STALL cleanup between
cold and resume control paths. Both require exact slot, EP0 and current TD
event identity. Reset Endpoint must succeed and leave Stopped; Set TR Dequeue
Pointer must succeed and match the retained ring's producer address. A timeout
or other unknown state cannot enter that recovery. Resume still fails after
the rejected mandatory request; cleanup does not turn it into success.
The temporary cold oracle for this exact keyboard logs post-HID EP0 state and
standard GET_STATUS. Boot90's `native-latest-log.txt` records a successful cold
reply, status0, endpoint Running. Its saved `camera/frame-0341.jpg` then records
the resumed keyboard initially Stopped, a fresh matched GET_STATUS STALL and
successful checked host cleanup back to Stopped. The coordinator failed the
USB resume and exited1. This accepts the cleanup and diagnosis, not recovery.

The retained owner now adds the complete reset-and-verify fallback used by Linux's
normal-resume failure path, limited to wholly owned USB2 boot-HID leaves. A
cold snapshot is eligible only when every interface is bound keyboard/mouse
HID at alt0 with one interrupt-IN endpoint, all report bytes were captured,
the device has one configuration, bcdUSB<=2.00, and no serial-number string.
Devices requiring BOS/serial verification, other classes/configurations,
alternate settings, unbound interfaces, hubs and data devices refuse fallback.

Only an exactly completed mandatory GET_STATUS STALL with successful host
cleanup can enter fallback. A timeout, changed descriptor or other failure
still stops immediately. The leaf's endpoints must already be Stopped with no
foreign endpoint or child. Reset targets its retained downstream port and
requires unchanged speed/connectivity. Successful xHCI Reset Device must prove
Default/address0, EP0 Running and every old non-EP0 endpoint Disabled before
posted leaf events are retired and old HID rings are cleared. All original
slots, rings, buffers and command-input backing remain owned on every path.

Readdressing is followed by exact device/configuration/report comparisons,
configuration readback, restoration of accepted class requests, endpoint
context/dequeue checks and another mandatory GET_STATUS. Held input releases
must reach Seat before success. Fresh HID TDs wait until every hub-tree proof
has passed. All stages share the original two-second deadline; the reset path
uses Linux's low-speed 200ms reset wait, 50ms reset recovery and 10ms address
settling. The existing normal resume 40+10ms waits are unchanged.
Native92 accepted this lifecycle in frozen `hid-reset-d8da7339` (SHA-256
`d8da73394a2ae3fd08fec28fc8c5cebff36ac8ba47c6f78e73c7a4f78bc983e6`).
`results/deck-20261104/boot92/native-latest-log.txt` records the same fresh
keyboard GET_STATUS STALL, then the exact leaf-port reset at 53.4399s,
Default/address0/EP0 Running/non-EP0 Disabled proof at 53.4447s, and unchanged
device/configuration/reports/class state with mandatory status0 at 53.5438s.
Both fresh HID TDs (DCIs3/5) were published only after all seven tree identities
passed at 53.6922s. Usb0Resume acknowledged at 53.6937s; the original ECM peer
delivered fresh RX/TX/notification traffic. The full abort graph, including
TouchResume, completed and init required its success acknowledgement. Exact
1 MiB Ethernet after the cycle passed in `ethernet-after-acpi-abort.json`.

Twenty-six host tests and the native release build pass, including real cached
keyboard descriptor fixtures and negative eligibility, command, transfer-length
and ordering cases. Working code/fixtures match the frozen source archive;
only these evidence docs changed afterward. Physical key/mouse reports after
the leaf reset and touchscreen contact after this cycle remain unverified.
No actual S3 entry occurred in this abort test.

## Real S3

Real S3 loses the controller's saved state. Save succeeds, but Restore reports a
Save/Restore Error (`USBSTS 0x411`, seen on both controllers). As in Linux `xhci_resume`,
usbd then resets the controller, builds new rings and enumerates every port with the
startup path. The DMA domain, MSI and the `seat` and `ethernet` channels stay the same;
old ring memory stays allocated. Clients keep their channels, but devices are new, so
in-flight transfers and USB link state do not survive. A no-power-loss cycle still takes
the retained path above.

The dock adapter returned with an exact 1 MiB round trip after wake in
`results/deck-20261105-power/main-b/`. Physical input after wake has no operator check yet.

## Storage after a reset

A failed restore resets the controller and enumerates again (`Xhci::reinitialize`). The disk's client,
`fsd`, keeps running, with the window it mapped and the size it read. The new attachment therefore reuses
that window and refuses a disk of another size: `disk: not the disk that was here before the reset`, and
requests get no device (-19) until the disk returns. Requests wait in the channel during the transition,
so `fsd` sees only a slow request. Size is the only identity it checks, so two sticks of exactly the same
size can't be told apart.

`results/deck-20261105-power/usb-s3-a` is real S3 on the Deck with the Cruzer mounted read-write: 3 MB written
and synced before sleep read back with the same SHA-256 after wake, a second 3 MB was written after wake, and on
SteamOS both files matched and `e2fsck -fn` reported no errors.
