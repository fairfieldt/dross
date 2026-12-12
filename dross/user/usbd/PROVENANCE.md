# Hardware references

The bounded EP0 protocol-STALL cleanup follows `finish_td`,
`xhci_halted_host_endpoint`, `xhci_handle_cmd_reset_ep`, and
`xhci_handle_cmd_set_deq` in Linux
`5619b098e2fbf3a23bf13d91897056a1fe238c6d`,
`drivers/usb/host/xhci-ring.c` (SHA-256
`7460fb5f3e70cf944c3cb8381615d680b9e61d878b8069ee228c6dd575422a68`).
Every control STALL halts the host endpoint, including a device-side protocol
STALL on EP0. Reset Endpoint followed by Set TR Dequeue Pointer skips the
completed failed TD. The output-context address must match the requested
producer. This recovery does not make the failed USB request successful and
does not authorize an automatic retry, device reset, or ring retirement.

The resume timing audit used the same commit's `drivers/usb/core/hub.c`
(SHA-256 `48ddf7d03c2134845831042b025bd7689e981dd9413f8a4e70a83dffaee2d64c`)
and `include/linux/usb.h`
(`7eb44ab582cdcb6039d72bfed947a4e1a396a89cc0b9727d090f0f4998c2bc00`).
`usb_port_resume` waits the 40 ms resume timeout and the subsequent 10 ms
recovery interval. `finish_port_resume` requires standard device GET_STATUS;
its optional persistent-device fallback resets and verifies the whole device.
The boot90 diagnostic retains the status proof and does not implement that
fallback. No additional normal-resume delay was added for the keyboard in boot88.

The subsequent HID-only reset-and-verify path follows that fallback and
`usb_reset_and_verify_device`/`descriptors_changed` in the same Linux `hub.c`,
and `hid_post_reset` in `drivers/hid/usbhid/hid-core.c` (SHA-256
`d543b0101776c074f2e3d309558aa072ed46f585bec117ad1d8afdb41cfcbc42`).
The latter verifies unchanged HID report bytes before restarting input.
`xhci_discover_or_reset_device` in `drivers/usb/host/xhci.c` (SHA-256
`447f1427e5f1d6184d9644f9a7b0519e47d432791b266777d597aec2cb25a6bd`)
handles the host's non-EP0 resources after Reset Device. The Rust path retains
and reuses its backing after checked disable instead of freeing those rings.

[Intel xHCI 1.1](https://www.intel.com/content/dam/www/public/us/en/documents/technical-specifications/extensible-host-controler-interface-usb-xhci.pdf),
sections 4.6.5/4.6.11 and 4.8.3, define the Address Device, Reset Device and
endpoint-state transitions. Software stops endpoint activity before the leaf
port reset. A successful Reset Device completion and output context must prove
the old endpoints disabled before ring reuse. Address Device receives the
retained EP0 producer/DCS. Input TDs restart only after identity/state proofs.

`xhci_queue_ctrl_tx` in the pinned `xhci-ring.c` sets Data Stage ISP; the new
Rust control-event tracker similarly consumes the short event before Status.
Cold snapshot and resume identity reads require the exact requested byte
count. No GPL source bodies are compiled or copied into the driver.

The `tests/data/keyboard-04d9-2013-*` fixtures are read-only cached SteamOS
sysfs descriptors archived at `results/deck-20261104/keyboard-04d9-2013/`.
The 77 USB descriptor bytes contain the 18-byte device and 59-byte config.
Report fixtures are named by configuration interface number: cached HID node0
is interface1's 166-byte consumer report, while node1 is interface0's 62-byte
keyboard report. The native snapshot reads by interface number directly.

| Fixture | SHA-256 |
|---|---|
| `keyboard-04d9-2013-usb.bin` | `7cf345445dd9b77909cc21e3a4677b44dc158fb63b1c261b77566318d7da5c37` |
| `keyboard-04d9-2013-interface0-report.bin` | `f9655a3edfbbd6456802a9643cd138ee859aa1f1ae03bc21c522edfac1343ae2` |
| `keyboard-04d9-2013-interface1-report.bin` | `53769025a397fb276e5ac1c8e1fea5398395dbd7ea37405f9c334edf77674099` |

Native92 accepted the complete retained reset lifecycle on this exact keyboard
in `hid-reset-d8da7339` (binary SHA-256
`d8da73394a2ae3fd08fec28fc8c5cebff36ac8ba47c6f78e73c7a4f78bc983e6`,
frozen source SHA-256
`ebf6c9e312acdc33a335f78de4f2c7f0d668283d2493114604e34c4eae4003a4`).
See `results/deck-20261104/boot92/native-latest-log.txt` and
`ethernet-after-acpi-abort.json`. The reset/state/identity/class/status proofs,
fresh queue ordering, full graph acknowledgement and exact Ethernet transfer
passed. This does not establish physical HID input after reset, other devices'
reset behavior or actual S3 survival. Code and fixtures remain byte-identical
to the frozen archive; the acceptance documentation is updated separately.

The retained hub-tree resume additionally follows Linux's `usb_port_resume`
and `finish_port_resume`: inspect the parent's downstream status, leave U3 or
USB2 suspend, clear the corresponding wake change, wait recovery and probe
the child using standard EP0 requests before restarting its driver TDs.
The Deck reference cache inputs used for this path are:

| Source | SHA-256 |
|---|---|
| `drivers/usb/core/hub.c` | `423fb46bfc93821994a414e2e0511add525ef225dbc0dd3331d017452038988a` |
| `include/linux/usb.h` | `edfaedd90cbb28ff7d5058b09d473635d06c4f7a6a8d70f46b39f55fc1ca3750` |

Exact parent hub/port identity is retained during enumeration, including
ports above 15 whose xHCI route nibble is saturated. Wake operations share one
two-second tree deadline. Failed EP0 probes retain their DMA buffer in the
controller owner. Uncertain or unsupported failures enter its existing
quarantine path and license no endpoint refill or buffer retirement. Only a
completed STALL with successful cleanup and a complete qualified HID snapshot
may follow the checked leaf reset path above.

The Rust driver is new MIT-licensed code. Linux and QEMU are references and test
tools; their driver code is not compiled or linked into `usbd`.

The USB hub and Ethernet work consulted Linux commit
`5619b098e2fbf3a23bf13d91897056a1fe238c6d`:

- `drivers/usb/core/hub.c`, `drivers/usb/host/xhci.c`,
  `drivers/usb/host/xhci-mem.c` and `include/uapi/linux/usb/ch11.h` for hub
  descriptors, port power/reset, route strings and transaction translators.
- `drivers/net/usb/cdc_ether.c` and `drivers/net/usb/r8153_ecm.c` for CDC-ECM
  binding and the RTL8153's standard Ethernet configuration. The PHY-management
  register interface in `r8153_ecm.c` is not currently implemented.
- `drivers/net/usb/usbnet.c` for terminating RX/TX/status URBs before HCD
  suspend and refilling them on resume; `drivers/usb/host/xhci-ring.c` for
  stopped-endpoint cancellation and Set TR Dequeue Pointer at the producer.
  The native cancellation helper verifies command completion and output-context
  dequeue readback while retaining all backing on failure. See `POWER.md`.
- `drivers/net/usb/r8152.c` for the distinction between the vendor configuration
  and ECM. No vendor-mode initialization or firmware patching is imported.

QEMU v11.1.0 `hw/usb/dev-network.c` provides the CDC-ECM acceptance device. The
test chooses ECM by descriptors rather than assuming an index or configuration
value. The owner's Anker A8380 RTL8153
SuperSpeed descriptors are captured in `tests/data/anker-rtl8153-superspeed.bin`.
They confirm and test parsing of ECM configuration 2, bulk maximum packet size
1024 and bursts of four packets. The fixture itself is descriptor evidence;
the later native hub/link/packet acceptance in boots69/79/92 is recorded in
POWER.md.

The driver exposes the existing OETH v1 channel protocol described in
`../../unix/ethernet/PROTOCOL.md`. It is one Ethernet-port capability; clients
receive no USB controller, interrupt or DMA authority.

## OHCI engine, the AX88179 and the Memory Stick reader

The OHCI engine (`src/ohci/`, `src/ohci_hw.rs`, `src/ohci_handoff.rs`), its bulk-only and UFI-over-CB disks
(`src/msc.rs`) and the AX88179 (`src/ax88179.rs`, `src/ohci/network.rs`) are new MIT-licensed code written against
the OpenHCI 1.0a specification, with these files of Linux commit `5619b098e2fbf3a23bf13d91897056a1fe238c6d` read as
references (none is compiled or copied):

| Source | Followed for | SHA-256 |
|---|---|---|
| `drivers/usb/host/pci-quirks.c` | `quirk_usb_handoff_ohci`: ownership change, the 5 s wait, forcing it, legacy emulation off, the ALi M5237 (10b9:5237) whose FMINTERVAL is never written there | `490a44a2447031469c30f734380580fe45facf03d19a7c03e075434338c8de64` |
| `drivers/usb/host/ohci-hcd.c` | `ohci_run`'s order (reset, FMINTERVAL, PERIODICSTART, lists, RH_A, LPSC, power-good wait), `ohci_irq` | `11d2e0f8d97cf007fec98466459582b94e7d6d7e3ffafa400537b0c27598a518` |
| `drivers/usb/host/ohci-q.c` | TD fill (rounding only on the last IN TD, 4 KiB pieces), `ed_halted` (drop the rest of a halted transfer, keep the toggle carry), done-queue reversal, unlinking after a frame | `ae72253915658e02f3f24b078b7850e5851d300632b049c8531d80109bb430cc` |
| `drivers/usb/host/ohci-hub.c` | port reset as 10 ms pulses up to 50 ms, change bits, RHSC masked until the ports are read | `550a8e1c25282078356efb05e4144d3632e5936805313f86b7561d4be0e50147` |
| `drivers/usb/host/ohci.h`, `ohci-mem.c`, `ohci-pci.c` | register and descriptor layouts | `d77851bd9d32c2e29fbeb1ca5f527856be82c0cb7642673e8f7157c577cf7900`, `5483c5aa6e5cc9c5a97075b45980065589a7d5f651c1127d40de866fbb96082a`, `661abe43435e15a286a2345c959b80429a33846d1fe1d750cf6564e5a7f7e387` |
| `drivers/usb/storage/transport.c` | bulk-only stall handling and reset recovery; CB transport and its auto-sense | `d0f3e12e12db2b9912252c54eea9673183aa3a1095a18b3e96e2bdd2680210e9` |
| `drivers/usb/storage/protocol.c`, `unusual_devs.h`, `usb.c` | UFI's 12-byte commands and fixed lengths; 054c:0069 as UFI over CB with one LUN | `214ffe1b443e66f35d5345ae6651bd32d165115d706f24f130636d458c2908ff`, `7b1a19e507e421fa6c79320ba46dc5c6b9908b48bb8c0097d2ec14ec76142fc6`, `dccfb9444fc576f1d5389901ec7db003b374b62d0b0b2e8a20d2e83405aa6c82` |
| `drivers/net/usb/ax88179_178a.c` | `ax88179_reset`, `ax88179_link_reset` (AX88179_BULKIN_SIZE's last row at full speed), `ax88179_rx_fixup`, `ax88179_tx_fixup`, `ax88179_status`, `ax88179_stop`/`unbind`, `ax88179_set_multicast`, `ax88179_set_features` | `c31c397ebf534e372afafc4181df82f7c2fd3b7cbf0cbdc4eab79508a9983411` |

QEMU stable-10.0's `hw/usb/hcd-ohci.c` (SHA-256 `0ebe80978ac3067806e603c894054b9281224dd8f75504b8ad8bf67722a714ca`)
explains two things the tests met: it services an OUT TD once per packet and stops with an unrecoverable error when one
endpoint is serviced more than 33 times in a frame (`ED_LINK_LIMIT`), so disk writes go in 32-packet transfers; and a
transfer to a device that left is never retired, so waits watch the device's port. `hw/usb/dev-hub.c`
(`26b979addcbd861348d1effc3a8270fcea0a75cc2698ee93399df736cb237ec9`) and `hw/input/hid.c`
(`93cd188f44c159a6f57261c7d23b4085cf214f26da69f3f313342c32e2480a58`) explain which keyboard takes QMP's keys (the one
made last). None of the QEMU code is in usbd.

Not proven on hardware: the BIOS handoff (unit tests only: QEMU's OHCI has no SMM owner), low-speed devices (QEMU's
are all full speed), the AX88179 (no QEMU model) and the Memory Stick reader (no UFI device in QEMU).
