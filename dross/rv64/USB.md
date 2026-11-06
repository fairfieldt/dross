# Native xHCI acceptance on the Unmatched

The `rv-usb` RAM image runs the Cedar bring-up and a bounded ASMedia ASM1142
xHCI acceptance test. It requires the explicit coherent physical-DMA capability
from [DMA.md](DMA.md). It also runs the existing USB enumeration/HID engine and stops cleanly.
The RV64 host enables input only; it does not configure storage or networking.

```sh
cd dross
./rv64/build.sh rv-usb
python3 rv64/run-unmatched.py target/dross-rv64-rv-usb.Image \
    --port /dev/cu.usbserial-201201 \
    --log ../results/rv64/cedar-20261105/native-usb-next.log \
    --expect 'rv-usb: HID controller halted and all DMA reclaimed PASS'
```

The test finds the controller through firmware's bridge topology, validates
register offsets and 64-bit/4 KiB page support, requires it halted, and resets
it with bus mastering disabled. It builds command/event rings, an event segment
table, a device-context array and any required scratchpads in pinned coherent
RAM. After publishing those structures it enables the ancestor bridge path
and the controller's bus mastering, starts the controller, and rings two
No Op commands in sequence. A two-second deadline bounds the completion wait.

The command-completion event must identify the exact command TRB and report
success. Teardown stops the controller, waits for Halted, disables and reads
back bus mastering, restores ancestor bridge commands and explicitly reclaims
the pinned buffers. If halt cannot be proven, the kernel retains the backing.
The HID engine then takes the controller, enumerates devices, services events
for two seconds and proves quiescent reclamation again before system halt.

`results/rv64/cedar-20261105/native-usb-noop-1.log` passed on four physical
application harts. Command/event addresses were `0x8c379000` / `0x8c37a000`,
with three events consumed. Final USBSTS was `0x11` (halted plus port change),
PCI command `0x402` (memory decode, INTx disabled, bus mastering off).
Image SHA-256: `91d8baaec3b1c845dd945549f3998b5b4ac06a2d20976b56630e7f494d767da3`.
The exact image, CRC and manifest are archived beside the transcript.

## MSI receiver and native HID

The FU740 bootstrap delegates only the firmware-described PCIe MSI PLIC source
(56 on this board), separately from the UART source. Userspace owns the
DesignWare MSI receiver, programs its coherent target, enables vector zero,
and programs the controller's MSI capability. Each completion requires both a
notification and the receiver pending bit. Device pending state and root MSI
status are cleared before PLIC ACK. A second command verifies redelivery.
Host registers and bridge commands are restored after bus mastering stops.

`native-usb-msi-2.log` passed both command deliveries/ACKs and reclamation.
Earlier INTx and MSI attempts discarded an initial notification without ACK;
their logs/source are archived, and the failed INTx experiment was removed.
Those attempts do not establish that legacy PCI interrupts are unsupported.

The existing usbd engine now lives in `usbd::driver`, with the normal x86 service
entry point wrapping it. Its x86 PCI/IOMMU/MSI path remains explicit. A native
RV64 host supplies the mapped controller, an explicitly trusted physical DMA
space, the DesignWare receiver's PLIC notification, and bus-master callbacks.
No IOMMU request silently becomes physical DMA. The physical allocator retains
all ring/scratch/control buffers until controller halt and BME-off, including
buffers the engine deliberately retains across reset attempts.

`native-usb-hid-1.log` enumerated ASMedia hubs 174c:3074 / 174c:2074,
Kensington mouse 047d:1020 and keyboard 0853:0145. Both HID interrupt endpoints
became ready. The attached 058f:6387 storage device was identified but not
configured by the input-only host. The controller then halted and all native
DMA buffers were explicitly reclaimed before successful system halt.

The engine cross-checks on x86 and RV64. All 26 parser/control/topology host
tests passed. The x86 SMP4 QEMU audit run passed native selftests, IOMMU DMA
checks, keyboard `a`/`b`, mouse movement/click and `all checks passed`; raw UART
is `usb-library-x86-serial.log`. Both four-hart headless RV64 desktop suites pass.

The physical desktop supplies its existing seat endpoint to the same HID
engine, alongside serial input. Ctrl-D on UART stops USB first, then the
compositor and terminal, so device DMA cannot outlive desktop teardown.
Current USB scope is hub traversal, hotplug ([HOTPLUG.md](../user/usbd/HOTPLUG.md))
and supported HID reports; USB power management and native network services are
separate work. Capture files and exact images remain in the evidence directory.

## Confirmed physical input and teardown

The user confirmed "Both work" for USB keyboard typing and mouse movement/click.
`results/rv64/cedar-20261105/usb-desktop-confirmed.png` shows the terminal's
`echo usb` / `usb` result and a moved pointer. UART Ctrl-D then recorded all
four USB observation flags, controller halt with all DMA reclaimed, compositor
and terminal cleanup with zero child-account charge, and successful system halt
in `usb-desktop-confirmed-cleanup.log`. The same RAM image is restored live
in `native-usb-desktop-live-2.log`. No media or persistent firmware was written.
