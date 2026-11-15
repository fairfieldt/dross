# Apple BCM4387 Bluetooth transport

The Bluetooth half of the M2 Air's BCM4387 is PCI function 01:00.1
(`14e4:5f71`), beside Wi-Fi's 01:00.0. This crate boots its firmware and moves
HCI packets over the chip's shared-memory rings ("converged IPC"). It follows
Linux's `drivers/bluetooth/hci_bcm4377.c` (v6.12, SHA-256
`62180442f7ecb083b64289b8970159ef543a5fd6953c2847901ef419562cb88e`) step by
step; function names in comments are that file's. Everything above HCI is
shared with other platforms: the host is `driver/bt-host`, the service API
`dross/user/bluetooth-control`.

`transport::Device::start` does, in order: the vendor configuration-space
windows (`bcm4377_init_cfg`), the OTP read for stepping and module vendor, the
firmware hand-over by DMA address (`bcm4377_boot`, bootstage 0 to 2), the RTI
states that publish the context structure and bring up the control ring
(`bcm4377_setup_rti`), and the control messages that create the HCI, SCO and
ACL rings (`bcm4377_hci_open`). `setup` then sends the loader's calibration and
the PTB table by vendor HCI commands and programs the device address if the
chip still has its placeholder (`bcm4377_hci_setup`). After that `send`,
`poll` and `recv` carry unframed HCI packets. Completion rings are polled; the
function's interrupt is left off.

`src/transport_tests.rs` runs all of it against a CPU model of the chip: boot
loader, RTI, control ring, a small HCI controller and ACL data both ways.

```sh
cd driver/apple-bluetooth
cargo test --target-dir ../../target/apple-bluetooth
cargo check --lib --target aarch64-unknown-none --target-dir ../../target/apple-bluetooth
```

## On hallow

Bluetooth runs in its own process, `apple-bluetoothd`
(`dross/user/apple-bluetoothd`), so a fault on its BARs ends that process only
and Wi-Fi, on the same chip, carries on. The kernel gives it its own capsule
(`hardware/apple-bluetooth`): the function's ECAM page, room for its BARs, and
the loader's address and calibration from the device tree's `bluetooth@0,1`
node.

The DART domain, the root port and the chip's power belong to the Wi-Fi owner,
`apple-pcie-link %mode=wifi`. The two talk over one channel (`src/owner.rs`):

1. `apple-bluetoothd` allocates a 2 MiB DMA region and sends its handle. The
   owner maps it at IOVA `0x400000` before either function may master the bus,
   and keeps the handle, so the region outlives the Bluetooth process.
2. Once Wi-Fi's firmware is up, the owner raises the root port's memory limit
   to cover Bluetooth's BARs, routes requester 01:00.1 to DART stream 0 and
   says go.
3. `apple-bluetoothd` resets its function, places BAR2 at bus `0xc2000000` and
   BAR0 at `0xc3000000`, and runs this transport, `bt-host` and the
   `bluetooth/control` service.
4. Before the chip loses power the owner asks it to stop; it turns bus
   mastering off and answers, and starts again from the firmware boot when the
   owner says power is back.

Firmware comes from macOS's own files and stays out of git.
`dross/aarch64/apple/bluetooth_firmware.py` packs the Hokkaido (J413), stepping
C2, USI pair from `/usr/share/firmware/bluetooth` and records their hashes in
the image manifest.

```sh
cargo xtask image hallow --out DIR --quake-data DIR_WITH_PAK0 -- \
  --address 192.168.0.206/24 --gateway 192.168.0.1 --wifi [--bluetooth-check]
```

Bluetooth is in every hallow image. `--bluetooth-check` adds one read of the control service to the boot: describe,
status, a discovery whose device list goes to the log, and the paired devices.
It pairs with and connects to nothing. The short test packet takes the same
option: `build-wifi-packet.py ... --bluetooth`.

Paired devices are kept in the `bonds` file of fsd's private `bluetooth` store on dross-data
(`user/bluetooth-control/src/store.rs`), read at the first session and written after each pairing
or Forget; `test-virtio.py bonds` checks them across a reboot. A paired LE keyboard or mouse is
read in HID boot protocol over GATT (`driver/bt-host/src/hid.rs`): once its link is encrypted,
its boot input reports notify, and apple-bluetoothd hands them to the seat as a USB one's are.
A device with only report-protocol reports is not used yet. Paired keyboards and mice connect again
by themselves after a restart or when back in range: while nothing else runs, the host waits for them
on the controller's Filter Accept List (with their IRKs on its resolving list), scanning a fifth of
the time. Connections and pairing use the controller's public address, so a paired device knows this
machine across restarts. A device disconnected on purpose waits for Connect; `test-virtio.py
reconnect` checks the whole path across a VM reboot with a simulated controller and mouse.
