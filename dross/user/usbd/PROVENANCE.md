# Hardware references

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
