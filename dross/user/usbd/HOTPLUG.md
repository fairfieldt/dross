# Devices coming and going

A root port reports a change through a Port Status Change event, and a hub through its status change endpoint (one
interrupt TD, packet-sized, always queued when the hub isn't being served). Both then use the same rule
(`topology::port_plan`): a device we hold leaves if the port is disconnected or its connect bit changed, and a connect
change attaches, after 100 ms for contacts to settle, through the startup enumeration path.

Removal goes children first. Each device's slot is disabled, then its posted transfer events are dropped. Everything that
device used is one DMA group (`DmaSpace::set_group`, slot number), so `free_group` returns all of it: on x86 an IOMMU unmap,
on the FU740 a physical reclaim. The controller holds no pointer to it once Disable Slot completes. If Disable Slot fails,
nothing is freed and nothing new attaches (`wedged`), because the controller may still own that memory.

Held keys and mouse buttons are released through the seat when a device leaves. A device that fails during setup no longer
stops the driver: a command or control timeout just ends that device's setup, and a device that never answered as one
gets its slot back. One that was addressed keeps its slot until it leaves, even with no driver, since the controller
could otherwise give another device the same address.

## Input during an attach

Every wait in the driver is `try_wait_event` (`delay_ms` is one with nothing wanted). It serves keyboard, mouse and
controller completions as they arrive, and repeats held keys: that touches only the endpoint and the seat and never waits,
so it can run in the middle of any setup. Port changes and hub reports stay queued for the main loop, so a removal during
an attach waits for that attach to end, fail or time out, and tears down after it. It's off during controller power
transitions, whose proofs need endpoints to stay as they are, and while a slot is disabled.

`linux/usb-hotplug-test.py --gap` moves a mouse throughout, under KVM, with guest timestamps
(`results/rv64-usb-hotplug-20261106/gap-*`). Longest gap between reports, before and after, on the same loaded host:
idle 75 and 77 ms (the noise floor), disk 167 and 93 ms, disk that never becomes ready 5129 and 72 ms, hub 250 and 50 ms.
A driver wait is at most 10 ms; beyond that the limit there is the host. A new device still waits for the attach ahead
of it, up to 5 s behind a disk that never becomes ready, and network and block traffic wait too.

## Disks

The 1 MiB window is shared with the block client, so it outlives the device. While a disk is away requests get -19 at once;
a transfer caught by the removal gets -5. When a disk returns, usbd compares block size, count, vendor, product and, if both
reads worked, the serial number: another disk is refused and requests go on getting -19. Accepted, its GENERATION
(block protocol, `user/fsd/README.md`) changes, and fsd discards what it held and mounts again, replaying the journal.
Unsynced data is lost, as in a power cut, and open files fail until reopened.

A disk whose serial can't be read and that matches in size and IDs can't be told from its twin.

A command has 30 s and a flush 60 s, Linux sd's limits. One that runs out is reset as Linux does it (bulk-only reset,
cleared halts, both endpoints stopped and configured again past the abandoned TDs) and sent once more; if that fails too,
the disk stays failed until it leaves. Slow is not stuck: QEMU's stick finishes a flush when the host's fdatasync does,
which took up to 15 s on loaded voyage (`results/usb-disk-flush-20261109`). Pulled from its root port, the disk fails the
command in flight within a second instead (`linux/usb-hotplug-test.py --disk`: first error after 0.2 to 0.8 s in 10
cycles, 5.0 to 5.6 s in 7 of 10 before); behind a hub, the limit still applies.

## OHCI

The OHCI engine (the VAIO's ALi M5237s) follows the same rule: a root port's change comes through the root hub's
interrupt (RHSC), a hub port's through its status change endpoint. It also reads the root ports on every pass of its
loop: a change the interrupt hasn't reported within 200 ms is acted on as if it had, and logged as found by looking.
Each root port's raw status is logged at the start and at each change (16 a port), since the VAIO's Bluetooth module
never showed up through the interrupt.

A usbd holds `ethernet` and, if given, `ethernet2`: netd's two links. `%NAME-adapters=` (`ax88179`, `cdc-ecm`) says
which adapters a channel takes; unsaid, it takes any. An adapter that arrives takes the first free channel that takes it,
and one that leaves says link down and frees its channel for the next. On the VAIO usbd-14 holds both: the AX88179 on
`ethernet` and the Raspberry Pi bridge (CDC-ECM) on `ethernet2`, in the adapter's own hub or alone in the port. The xHCI
engine still serves one adapter, on `ethernet`.

QEMU's OHCI stops with an unrecoverable error past 33 passes over one endpoint's TDs in a list walk, and an OUT TD takes
one a packet: there, no more than 32 OUT packets wait on an Ethernet adapter's endpoint (`engine::QEMU_OUT_PACKETS`).

## Tests

`cargo test -p usbd --lib` covers the plan, the hub descriptor and the change bitmap. `user/fsd/tests/run-adapter.sh` covers
the remount, with e2fsck afterward.

`linux/usb-hotplug-test.py` drives QEMU KVM through the monitor: root and hub ports, nested hub trees, input after each
return, exact accounting. `--disk` does the same under fsd with reads and writes running.

`rv64/build.sh rv-usb-hotplug` makes a RAM image for the Unmatched that switches hub port power and requires the
accounting to return exactly, without using the GPU. `DROSS_RV_USB_SOAK=CYCLES rv64/build.sh rv-desktop` does the same under
the desktop. The FU740 board's xHCI root ports have no power switches (HCCPARAMS PPC clear), and every external
port is behind its on-board ASMedia hubs, so those hub ports are what it switches.

Results are in `results/rv64-usb-hotplug-20261106`.

`user/usbd/tests/ohci-qemu.py` covers the OHCI engine's root and hub ports (`hotplug`), and `ohci-ecm-qemu.py` its
Ethernet: QEMU's usb-net plugged after usbd started, behind a hub beside a keyboard and a mouse (`hub`), on a root port
(`root`), or as the second of two adapters (`two`), with DHCP, DNS, TCP both ways, UDP frames of whole packets, and a
pull and a replug (`results/vaio-c1msx-ecm-20261212`).
