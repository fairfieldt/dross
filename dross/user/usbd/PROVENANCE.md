# Hardware references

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
controller owner and enter its existing quarantine path; they do not license
endpoint refill, buffer retirement or device re-enumeration.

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
value. Realtek configuration availability and the Anker's high-speed/SuperSpeed
hub behavior still need physical acceptance. The owner's Anker A8380 RTL8153
SuperSpeed descriptors are captured in `tests/data/anker-rtl8153-superspeed.bin`.
They confirm and test parsing of ECM configuration 2, bulk maximum packet size
1024 and bursts of four packets. This is descriptor evidence, not a physical
link or packet test.

The driver exposes the existing OETH v1 channel protocol described in
`../../unix/ethernet/PROTOCOL.md`. It is one Ethernet-port capability; clients
receive no USB controller, interrupt or DMA authority.
