# Native xHCI acceptance on the Unmatched

The `rv-usb` RAM image runs the Cedar bring-up and a bounded ASMedia ASM1142
xHCI acceptance test. It requires the explicit coherent physical-DMA capability
from [DMA.md](DMA.md). It does not enumerate USB devices or access storage.

```sh
cd dross
./rv64/build.sh rv-usb
python3 rv64/run-unmatched.py target/dross-rv64-rv-usb.Image \
    --port /dev/cu.usbserial-201201 \
    --log ../results/rv64/cedar-20261105/native-usb-next.log \
    --expect 'rv-usb: coherent command DMA, completion and quiescent reclamation PASS'
```

The test finds the controller through firmware's bridge topology, validates
register offsets and 64-bit/4 KiB page support, requires it halted, and resets
it with bus mastering disabled. It builds command/event rings, an event segment
table, a device-context array and any required scratchpads in pinned coherent
RAM. After publishing those structures it enables the ancestor bridge path
and the controller's bus mastering, starts the controller, and rings a single
No Op command doorbell. A two-second deadline bounds the completion wait.

The command-completion event must identify the exact command TRB and report
success. Teardown stops the controller, waits for Halted, disables and reads
back bus mastering, restores ancestor bridge commands and explicitly reclaims
the pinned buffers. If halt cannot be proven, the kernel retains the backing.
The acceptance image then exits and the kernel halts successfully.

`results/rv64/cedar-20261105/native-usb-noop-1.log` passed on four physical
application harts. Command/event addresses were `0x8c379000` / `0x8c37a000`,
with three events consumed. Final USBSTS was `0x11` (halted plus port change),
PCI command `0x402` (memory decode, INTx disabled, bus mastering off).
Image SHA-256: `91d8baaec3b1c845dd945549f3998b5b4ac06a2d20976b56630e7f494d767da3`.
The exact image, CRC and manifest are archived beside the transcript.

This proves controller reads and writes through the physical coherent DMA path.
The test polls; USB interrupts, device enumeration, HID input and storage need
separate bring-up. Normal desktop startup does not execute this test.
