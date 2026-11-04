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

This path does not implement platform S3 or USB device hotplug recovery.
