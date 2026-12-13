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
  each reassembled from packet-sized transfers. The bulk IN pipe is read only while an ACL link is
  open (`btusb::Links`, from the events passing through): an OHCI controller retries a NAKed bulk
  IN all through every frame, which keeps it reading memory for an idle radio, and QEMU's OHCI,
  with one transfer in flight for the whole controller, served nothing else while one waited.
- Only usbd's OHCI engine serves `hci`. Its xHCI engine (the Deck, x86-vm) does not yet: a USB
  Bluetooth controller there is the same `btusb::find` and the same link, on other glue.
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
  the truth. acpid answers only once its firmware is up, after init has handed USB over, so the
  first answer gets a minute (`switched::ASK_NS`); Status says the power is changing meanwhile, and
  a SetPower then waits for it. The default stays off, as acpid's is. The BIOS may leave the module
  on (XP's last state); acpid switches it off as it starts, and btd sees it arrive and leave
  without starting a host.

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
| Pairing is LE SMP (HostBackend) or SSP Just Works for one headset (classic.rs) | legacy PIN pairing only | PIN_Code_Request (0x16) and its reply (0x040D): a fresh 6-digit PIN from the kernel RNG, displayed only in Settings (BTCT DisplayPasskey), typed on the keyboard. No fixed PIN is attempted. Then Set_Connection_Encryption (0x0413). |
| L2CAP on BR/EDR only answers channels a peer opens (PSM 1, 3) | an HID host opens PSM 0x11 (control) and 0x13 (interrupt) itself, and accepts them when a paired device comes back | a HID host link: client and server channels, HIDP SET_PROTOCOL (boot), DATA input reports into the seat as usbd's HID reports go |
| HID is HID-over-GATT (`hid.rs`) | HID over L2CAP | boot-protocol reports: keyboard report ID 1, mouse 2 |
| Paired devices come back by an LE accept-list connect | a classic HID device pages the host | page scan on while a paired HID device exists, its link key from the private input store (`hid_links.rs`) |

The VAIO graphs give btd a seat writer and its own `bluetooth:files` view. Only when both
capabilities are supplied, the store is readable, and the pre-LE controller reports encryption
and no SSP does BTCT offer legacy input pairing. No discoverable mode: page scan alone is enabled
when a bond is available. Pair accepts only a discovered keyboard or keyboard+pointer combo; a
mouse-only peripheral has nowhere to type this PIN. Report-protocol-only devices are unsupported.
Failed authentication, refused boot protocol, timeout, and failure to save a new bond authorize
no seat input. The original discovery kit has neither capability and still refuses Pair/Connect.

The controller performs link authentication and encryption. On an established ACL link both must
succeed, the PSM 0x11 and 0x13 L2CAP configurations must complete in both directions, and
SET_PROTOCOL(boot) must succeed. Only then is the legacy combination key and selected device role
committed to fsd's private `bluetooth/hid-links` file (staged, mode 0600, synced, renamed). A
known device that pages back must authenticate again with that key; an unknown device is refused.
Disconnect holds a device off for this run; Forget removes its saved key before reporting success.
Powered-off and disconnected owners release the seat, and a new owner run starts with a writer reset.

## Memory

Every MiB counts on this machine (desktop/oscar/platforms/vaio.toml has the budget).

- btd runs all session, because Settings needs `bluetooth/control` to show "Off" and "Turn on".
  While Bluetooth is off it holds no host state: the broker registration, the two channels and its
  stated stack. bt-host's state exists only while the module is powered and present.
- Measured (the kernel's memory census, vaio/bluetooth-qemu.conf on QEMU, 2026-12-12): btd 132 KiB
  private, the same with the radio on after a discovery and off after it, of which 64 KiB is its
  main stack (8.8 KiB of it ever used) and 64 KiB its heap, which keeps its pages when the host is
  dropped; 120 KiB of text from the bundle; 16 KiB of page tables and a 32 KiB kernel stack. In
  the vaio-vm desktop (`initctl memory` in its terminal, Bluetooth off): the same 132 KiB, 188 KiB
  charged with its kernel share; bluetooth-switch-fake, QEMU's stand-in for acpid's switch, 84 KiB.
- usbd allocates the function's transfer buffers (5.3 KiB, in the device's DMA group) only while
  the module is on the bus. It frees them with the device: usbd-0f was 712 KiB private with the
  module there and 700 KiB without.
- The bundle carries btd's text once, shared, as every boot module's.

## Tests without hardware

- Host: bt-host's start-up and discovery against a scripted CSR 1.1 controller, with the answers a
  BlueCore gives (`driver/bt-host/tests/bredr.rs`); usbd's function matching, reassembly and link
  tracking (`src/btusb.rs`); the HCI link codec; the power sequence through the service with a fake
  switch and a fake transport (`bluetooth-control`'s `switched` tests, this crate's).
- QEMU under KVM on voyage: QEMU has no Bluetooth device, so `vaio/bluetooth-qemu.py` plays a CSR
  1.1 module (USB 044e:3001) over QEMU's `usb-redir`, on 00:0f.0's root port 2. It enumerates on
  usbd's OHCI as the real one would, answers HCI, finds two made-up devices, and comes and goes as
  `bluetooth-switch-fake` (acpid's `BTQ1`/`BTS1`, which QEMU's pc has no SPIC for) switches it.
  `vaio/bluetooth-qemu.conf` is the hardware kit's run there (below); the script judges its log.
  Between cycles init restarts btd: the old control connection must fail, a new connection to run 2
  through the same broker view must work, and the second cycle must still pass. Settings similarly
  holds a view of `bluetooth/control` alone to replace a lost connection without relaunching the app or
  repeating its previous power, pairing or search request. The vaio-vm desktop image starts btd and
  the fake switch the same way.

## On the machine

`vaio/bluetooth.conf` is the unattended kit: acpid, both usbd, btd and
`bluetooth-control-check %mode=counts %cycles=2`, which powers the module on through the broker
as Settings does, runs one discovery (an inquiry, no names: `%names=0`), powers it off, twice. Its
header lists the lines to read. It prints counts only, never an address but the module's own OUI,
or a name.

**Hardware result.** On the PCG-C1MSX, `bt-1` at `fbc5e8465` passed both cycles. USB release
1.19; events 0x81 (16 bytes every 1 ms), ACL IN 0x82 / OUT 0x02 (64 bytes); CSR manufacturer 10,
HCI and LMP 1.1, revision/subversion 0x0077, ACL 192 bytes × 8, SCO 64 × 8. The first inquiry
found no devices and powered off in 53 ms. On the second, power-on took 1378 ms; one BR/EDR
device answered in 5331 ms, without RSSI; power-off took 83 ms. Pair and Connect were refused as
Unsupported. The check exited 0. Evidence: `results/vaio-c1msx-bluetooth-20261212/bt-1-pass-pages.jpg`
and the saved screen frames 319, 455, 750, 766, 870, 890, 910, 962, 975 and 985. The synthetic
controller's USB and HCI revision values in the QEMU test are not measurements of this module.

**Verify in the resident desktop** (attended, no special boot kit needed):

1. Open Settings → Bluetooth. With the default power policy the page should say **Off** and offer
   **Turn On**. It should not show a paired device. Do not enable Bluetooth in the boot config.
2. Click **Turn On**. Wait for **On** and **Search for Devices** in that same window. Power,
   not opening Settings, is what should make the USB module appear and start HCI.
3. Click **Search for Devices**. This is an *active* classic inquiry. With no discoverable peer,
   an empty result is valid; to check reception, use a consenting discoverable BR/EDR device.
   Names can appear in Settings; do not record or publish nearby device identities. There is
   no LE scan. Only an eligible classic keyboard/combo can offer Pair.
4. Click **Turn Off**; wait for **Off** and the results to clear. Repeat from step 2 without
   relaunching Settings. If a step fails, record the step and `btd` / `usbd-0f` power, HCI or
   departure diagnostics, not names or addresses. Leave the module off.

**Paired-input check (pending on real hardware):** only after the user identifies a specific
owned, boot-protocol-capable BR/EDR keyboard or keyboard+pointer combo and puts it in pairing
mode. Do not photograph the PIN page or save a screen/packet trace during pairing. Choose **Pair**
beside that device alone. Type the six digits shown in Settings on the selected keyboard, then
Return. Verify the paired row, a short harmless input in a blank text field (and pointer motion
for a combo), Turn Off with a key held, and no repeating input after power-off. Turn On and wake
the keyboard; it should return without another PIN. Disconnect, Connect, then Forget and confirm
that it cannot send input or reappear as paired after turning off/on. End with the radio off.

`vaio/bluetooth-pair-qemu.conf` tests this through real btd, fsd and usbd using a simulated
CSR, controlled peers and a RAM disk. The simulated peer refuses the first PIN and accepts
a six-digit PIN on the next attempt, not a human typing the PIN. The checker validates the
manager-only display state, never the PIN value in a log. It checks unsolicited pages are refused,
no input or bond from failed authentication, pairing with encrypted HID, seat release on power-off,
btd restart and bonded peer reconnect, release and revocation after Forget, and durable revocation after an authenticated virtual-cable unplug. See the build/run
commands in the configuration and `results/vaio-c1msx-classic-hid/virtual-unplug-kit-2.log`. This test
used 224 MiB for its extra 64 MiB RAM disk, not as a desktop memory requirement. `bt-1`
physically verified power/discovery only; the synthetic proof is not a claim about physical HID.
