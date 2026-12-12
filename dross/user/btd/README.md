# btd: the Bluetooth owner over a transport driver's HCI link

ARCHITECTURE.md §2.5 names one Bluetooth host (`driver/bt-host`), one BTCT server
(`oscar-bluetooth-control`) and one program, `btd`, with an HCI transport trait, and for USB
controllers "a USB HCI transport in usbd feeding `btd`" (§4, the Deck). This crate is that program,
first for the Sony VAIO PCG-C1MSX's module (Alps 044e:3001, a CSR BlueCore, Bluetooth 1.1, full
speed, on OHCI 00:0f.0 root port 2) and for any USB controller of class e0/01/01. apple-bluetoothd
and the phones' phone-btd are the two other owners the architecture wants folded in; their
transports (the BCM4387's rings, the GENI UART with qca-bt) would become two more `Transport`s here.
That move is not part of this branch.

## Where the transport lives

The doc and the code agree. usbd owns every USB device and drives each function it knows on its own
endpoints, then serves the function's class protocol on an init-wired channel: CDC-ECM and the
AX88179 serve OETH to netd on `ethernet`/`ethernet2` (`user/usbd/src/ohci/network.rs`), disks serve
the block protocol. A Bluetooth function is the same shape:

- usbd (`src/btusb.rs`, pure and host-tested; `src/ohci/bluetooth.rs`, the OHCI engine's glue) takes
  a device whose first interface is e0/01/01 (or the ALi/Alps IDs Linux lists as non-standard) when
  its run holds an `hci` channel. It sets the configuration and leaves interface 1 (SCO,
  isochronous) at alternate 0. Commands go out as the class request on the default pipe, ACL data
  on the bulk OUT pipe. Events come in on the interrupt IN pipe and ACL data on the bulk IN pipe,
  each reassembled from packet-sized transfers.
- The channel speaks HCI link v1 (`user/hci-link/PROTOCOL.md`, registered as `HCI_LINK`): Info when
  a controller is set up, whole HCI packets each way, Gone when it leaves, Query from a restarted
  btd.
- btd holds the other end. Its `Transport` is that channel. Nothing above it knows the bus.

## Power

acpid owns the module's power: the SPIC's call 0x96 (`user/acpid/src/spic.rs`). Off unless
`%bluetooth=on`, and switched by `BTS1` on its `bluetooth` channel. btd holds that channel's other
end as `power`. The service's SetPower ends there:

- **on**: `BTS1 1`. The module comes onto root port 2, usbd sets it up and sends Info, and bt-host
  starts it: HCI_Reset, Read_Local_Version_Information, Read_BD_ADDR, Read_Buffer_Size,
  Read_Local_Supported_Features. Status says On only then. If no controller arrives within 10 s,
  btd switches the power off again and Status says Off; the log says why.
- **off**: the host is dropped, then `BTS1 0`. Status says Off once usbd says Gone. After 5 s
  without that, it says Off from acpid's answer, and the log notes that the device did not leave.
- At start btd asks `BTQ1` and Query, so a restarted btd, or an image with `%bluetooth=on`, reports
  the truth. The default stays off, as acpid's is.

A machine without a switch (a dongle on a powered port) gives no `power`. SetPower then only starts
or resets the host.

## What bt-host assumed, and what a 1.1 controller needs

bt-host was written for LE controllers (the BCM4387, the WCN3990) and, on the classic side, for the
phone's headset (`classic.rs`: secure simple pairing, SDP and RFCOMM servers). A Bluetooth 1.1
controller has no LE, no secure simple pairing and no extended inquiry response.

| Assumption | 1.1 controller | Change |
| --- | --- | --- |
| Start-up sends LE_Read_Buffer_Size and LE_Set_Event_Mask | Unknown HCI Command (0x01); the host breaks | below HCI version 4.0 (6), or after that refusal, no LE step: BR/EDR buffers. The LE controllers' sequence does not change: the phone's receive-only link allows only its listed commands. |
| Set_Event_Mask at start-up and discovery | Linux skips it below 1.2: "CSR 1.1 dongles does not accept any bitfield" | not sent on the BR/EDR path at all: the reset default has every event a host without secure simple pairing uses, and the LE host's masks would hide the connection and PIN events. |
| Discovery is an LE scan, then Write_Inquiry_Mode(2) and an inquiry | no LE; Write_Inquiry_Mode is 1.2 | without LE: the inquiry only, with mode 1 (RSSI) from 1.2 where the features say so, none before. Standard Inquiry Results (0x02) already parse. |
| Names come from advertising data or EIR | no EIR: every device is "Unnamed" | Remote_Name_Request (0x0419) for each classic device found without a name, bounded. Only with `DiscoveryConfig::names`, which btd sets and the phone's receive-only owner does not. |
| Read_Local_Supported_Features never read | needed for what the controller can do; the kit logs it | read on the BR/EDR start-up path only |
| Pairing is LE SMP (HostBackend) or SSP Just Works for one headset (classic.rs) | legacy PIN pairing only | PIN_Code_Request (0x16) and its reply (0x040D): a random 6-digit PIN the user types on a keyboard (BTCT's DisplayPasskey), "0000" for a mouse, as BlueZ's autopair does. Then Set_Connection_Encryption (0x0413). |
| L2CAP on BR/EDR only answers channels a peer opens (PSM 1, 3) | an HID host opens PSM 0x11 (control) and 0x13 (interrupt) itself, and accepts them when a paired device comes back | a HID host link: client and server channels, HIDP SET_PROTOCOL (boot), DATA input reports into the seat as usbd's HID reports go |
| HID is HID-over-GATT (`hid.rs`) | HID over L2CAP | boot-protocol reports: keyboard report ID 1, mouse 2 |
| Paired devices come back by an LE accept-list connect | a classic HID device pages the host | page scan on while a paired HID device exists, its link key from the store (`links.rs`) |

## Memory

Every MiB counts on this machine (desktop/oscar/platforms/vaio.toml has the budget).

- btd runs all session, because Settings needs `bluetooth/control` to show "Off" and "Turn on".
  While Bluetooth is off it holds no host state: the broker registration, the two channels and its
  stated stack. bt-host's state exists only while the module is powered and present. The resident
  size in vaio-vm is measured and reported in its commit and below.
- usbd allocates the function's transfer buffers (a few KiB, in the device's DMA group) only while
  the module is on the bus. It frees them with the device.
- The bundle carries btd's text once, shared, as every boot module's.

## Tests without hardware

- Host: bt-host's start-up and discovery against a scripted CSR 1.1 controller, with the answers a
  BlueCore gives; usbd's function matching and reassembly; the HCI link codec; the power sequence
  through the service with a fake switch and a fake transport.
- vaio-vm under KVM on voyage: QEMU has no Bluetooth device, so `tests/usbredir-csr.py` plays a CSR
  module over QEMU's `usb-redir`. It enumerates on usbd's OHCI as the real one would, answers HCI
  and comes and goes as `bluetooth-switch-fake` (acpid's `BTQ1`/`BTS1`, which QEMU's pc has no SPIC
  for) switches it.
