# dwc3d

USB device-mode driver for the OnePlus 6T: a DWC_usb3 at high speed, presenting one CDC-ECM function to the host and an OETH
capability endpoint to `unix-netd`. It's meant to make SSH over USB the phone's development link. Build:

```
cargo test --manifest-path dross/Cargo.toml -p dwc3d
cargo build --manifest-path dross/Cargo.toml --release --target aarch64-unknown-none -p dwc3d --features native --bin dwc3d
```

**This has not touched real hardware.** No phone exists yet, and no emulator models this controller. Everything below was checked
against a fake written from our reading of Linux's driver, so a pass shows the driver agrees with that reading, and no more. The
native binary builds but stops before it maps a register, because the non-coherent DMA memory and `socd` it needs don't exist yet.

## Layers

| File | Does |
| --- | --- |
| `controller.rs`, `regs.rs` | Takes over the core, reads the event buffer, sends endpoint commands |
| `trb.rs`, `layout.rs` | TRBs, and where everything sits in the one DMA region |
| `gadget.rs`, `descriptors.rs` | EP0's control stages, chapter 9 requests, what the device says it is |
| `ecm.rs` | Bulk frames both ways, zero-length packets, link notifications |
| `oeth.rs` | The OETH front end, over a `Channel` |
| `qcom.rs` | The wrapper, QUSB2 PHY tables, GDSC, clocks and rails |
| `native.rs`, `main.rs` | Register mappings and the serving loop on dross |
| `tests/fake/` | The fake controller, a scripted host and a stand-in for netd |

All DMA goes through `DmaMemory`, because nothing on this phone snoops the CPU's caches.

## Choices that need a phone to confirm

**One TRB to a cache line.** Four 16-byte TRBs fit a line, and a CPU write to one could put back a stale copy of another the device
just wrote. So each ring line holds a TRB and a link TRB to the next line, and changes hands whole. Linux uses a link TRB once per
256 entries. Using one on every line is our inference that the controller doesn't mind.

**ECM, not NCM.** macOS 27 ships both. Its `AppleUserECM.dext` matches an interface of class 2/6 and finds the data interface through
a union descriptor, and Linux's `cdc_ether` is everywhere. The device sends NETWORK_CONNECTION, then its speed, each time the data
interface opens: Linux starts with carrier on and follows these, and one forum report says a Mac shows "Not connected" without them,
which its driver's strings make plausible. This is from the drivers' match tables and strings
(`results/oneplus-6t/usb/macos-drivers.txt`), not from plugging anything into a Mac.

**Unplugging looks like suspend.** There's no VBUS sensing without a Type-C driver, so `qcom.rs` forces VBUS valid, as Linux does for
this tree's `dr_mode = "peripheral"`. An unplug then raises no disconnect event: the bus goes idle, the link is reported down, and a
replug starts with a USB reset. The disconnect path exists too, for whichever turns out to happen.

**A controller already running, or a full init.** `Driver::attach` needs only a clocked core, and stops it if it was running, however
it got that way. `qcom::power_up` and `qcom::phy_up` are separate calls, so an inherited controller skips them and a full init doesn't.
There's no option yet: which to use depends on what ABL leaves on, and `native.rs` does a full init until a phone says otherwise.
A full init resets the PHY, which would end an EUD session started from U-Boot.

## What the Qualcomm layer can show

`qcom.rs` **can only be checked for sequence and order.** Its tests compare the steps and values with Linux's `dwc3-qcom.c`,
`phy-qcom-qusb2.c`, `gcc-sdm845.c` and the fajita device tree. They can't show that the PHY's analog tuning is right, that a clock runs,
or that these registers can be reached at EL1 under QHEE. Linux's table has no 150 MHz master clock, so its request rounds up to 200 MHz,
which is used here; U-Boot uses 133.33 MHz. Rails L1, L12 and L24 are assumed to need `socd` and RPMh.

## Grants

| Name | Meaning |
| --- | --- |
| `@ethernet` | OETH v1 service channel |
| `@resource/usb` | Core registers, `0x0a600000`, `0xcd00` bytes |
| `@resource/usb-qscratch` | Wrapper registers, `0x0a6f8800`, `0x400` bytes |
| `@resource/usb-phy` | QUSB2 PHY, `0x088e2000`, `0x400` bytes |

Still to come from elsewhere: `layout::BYTES` of non-coherent memory, starting on a page and mapped for SMMU stream `0x740`, in place
of `NoDma`, and clocks, resets, rails, interconnect votes and the trim fuse in place of `NoSoc`. `qcom::Gcc` is the GCC half, for whichever process holds those registers.
It polls every 1 ms, as `rv-net` does; the core's interrupt is INTID 165.

## Not implemented

USB host, role switching, SuperSpeed and full speed: a host at full speed can enumerate the device but not configure it. LPM, remote
wakeup and test modes. An OUT data stage on EP0, since no request here takes data.

## The fake

It models registers, endpoint commands, a TRB cache that only looks at memory on Start and Update Transfer, and events gated by DEVTEN
and DEPCFG. Anything Linux's driver takes care never to do fails the test, and `[inference]` in its comments marks what we guessed.
`SplitView` shows stale bytes for a missing sync, and the fake's wrapper adds the rule SplitView can't see: a line has one owner at a time.
The tests in `the_fake_notices` take away one sync at a time to show that the fake catches it.
