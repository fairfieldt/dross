# GENI I2C and RMI4 touch

Portable native-driver foundations for the OnePlus 6's and 6T's GENI I2C buses and Synaptics RMI4 touchscreen, and
the GENI UART Bluetooth uses. The touchscreen's driver is userland's `qcom-touchd` (dross/user/qcom-touchd), which
runs this package's I2C and RMI4 code; COLD-PROBE.md has its start sequence and what the kernel grants it. Evidence:
`results/oneplus-6/port-20261111/touch/` in the primary checkout.

## Power and mapping boundary

The caller must hold exclusive powered MMIO, the 19.2 MHz SE source, wrapper clocks, pinmux, device rails and the
startup delay before constructing the controller. This package cannot acquire a physical mapping, enable a regulator,
load firmware, or reset a peripheral. For touch, the kernel's power profile 4 holds the clocks and rails and grants the
registers, the interrupt and the pins; qcom-touchd does the pinmux and the reset.

| Bus | Controller | Device |
| --- | --- | --- |
| Touch, I2C12 / wrap1 S4 | `0x00a90000+0x4000`, SPI357 / INTID389 | RMI4 at `0x20` |
| Speaker, I2C4 / wrap0 S4 | `0x00890000+0x4000` | MAX98927 at `0x3a` |

Touch needs wrapper1 master/slave AHB votes (GCC `0x5200c` bits 20/21), SE vote bit 26, halt `0x184d4`, RCG
`0x184d8`, GPIO49/50 in `qup12` mode, VIO enable GPIO88, LDO28 VDD and its BOB input, reset GPIO99 and attention
GPIO125. The R11 v2 pinctrl table places GPIO88/125 in EAST and 49/50/99 in NORTH; the non-v2 table must not be used
for this FDT. Speaker uses GPIO89/90 in `qup4` mode.

`i2c::inventory` is read-only once the owner has made register access safe.
`Controller::attach_powered` refuses absent I2C firmware (protocol3), disabled
FIFO, an existing DMA/GPI owner, nonempty FIFOs, active commands or unsupported
FIFO geometry before writing anything. `i2c::reset_engine` takes an engine a dead
owner left mid-command: it aborts the command, drains the FIFOs and requires the
engine idle, so the next owner's attach succeeds; `i2c::quiesce` turns off its
interrupts for a stopping owner. Firmware loading and GPI DMA are not implemented.
FIFO transfers use no DMA address or SMMU bypass.

The FIFO implementation configures four 8-bit MSB-first words per FIFO word and
400 kHz timing from 19.2 MHz. Repeated-start reads use STOP_STRETCH on the write,
then a final read with stop. Every command and abort has a deadline. NACK,
arbitration and incomplete transfers fail; a partial operation is never retried.
The driver makes one bounded abort attempt and stays poisoned after failure.
It never performs bus clear, PHY/controller reset or automatic clock cycling.

## RMI4 and input contract

`rmi4::Transport` owns page selection at register `0xff`; it invalidates its
cache on transport failure. PDT discovery accumulates interrupt positions and
finds F01/F12 with a bounded scan. It reads the F12 register descriptors to find
control8 and data1. Packet-register offsets count present registers, independent
of packet byte lengths. Missing descriptors or an unsupported object layout are
refused instead of guessing fixed offsets.

`Sensor::probe` reads geometry and the object layout. `configure` selects F01
normal/no-sleep/configured state and enables F01 plus absolute F12 attention.
It refuses flash-programming/invalid status and never issues a sensor reset,
F54 test, calibration command or firmware update. `read_frame` checks status,
acknowledges interrupt data, and decodes complete eight-byte F12 objects.

Finger and gloved-finger contacts retain hardware slot IDs. Palms, styluses and
other recognized non-finger objects are filtered. Malformed types, short packets
and out-of-range coordinates fail. `Seat` converts complete frames to the
existing `oscar_desktop::protocol::Input::TouchFrame`, in physical framebuffer
coordinates. An empty valid frame releases contacts. The owner must send
`Seat::cancel` after a transport error, reset, malformed report or disconnect,
before any recovery, so a lost contact cannot remain pressed.

The platform supplies a monotonic timestamp and sends the input through the
existing seat channel using `Packet::new(0, 0, Message::Input(frame))`.
qcom-touchd uses `rmi4::reporting` (the S3706B session the phones ran) rather
than `Sensor`, and writes its frames to the seat itself.

## UART (Bluetooth, `dross/phone/plans/bluetooth.md`)

`uart.rs` drives a GENI UART engine in polled FIFO mode, following Linux's
console FIFO path. `uart::inventory` only reads. `Port::attach` refuses,
before any write, firmware other than UART (protocol 2), FIFO disabled, DMA
or GSI on, FIFO width other than 32 or depth outside 4-63, or an active
transmit. `set_line` takes one of four fixed line states and the engine rate
the owner set; a baud the rate cannot make exactly is refused (Linux accepts
2 %, then 5 %). Every send, receive, cancel and wait is bounded by a poll
count. Nothing writes a GCC clock, the rate generator, the DFS bank select
`0x7c` or a pin. On the OnePlus 6 it carries the WCN3990 start-up to HCI
ready at 3.2 Mbaud (`results/oneplus-6/bluetooth-20261112/bt-stage3-boot-10`).

## Checks

From `driver/`:

```sh
CARGO_TARGET_DIR=../dross/target/phone-storage cargo test -p qcom-geni --lib --target aarch64-apple-darwin
CARGO_TARGET_DIR=../dross/target/phone-storage cargo build --release --target aarch64-unknown-none -p qcom-geni
```

The recording register model tests packing, repeated starts, FIFO byte order,
no writes on invalid handoff, error/no-retry behavior and bounded abort. Packet
tests cover paged PDT/descriptor discovery, configuration, error invalidation,
contact decode, complete-frame lift/cancel and OSCR packet round-trip. Neither
model implements the peripheral's silicon or analog bus behavior.
