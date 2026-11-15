# dwc3d

USB device-mode driver for the OnePlus 6: a DWC_usb3 at high speed presenting a CDC-ACM serial console carrying the kernel log
(1209:0002), CDC-ECM to `unix-netd` over OETH (1209:0001), or both as one composite device (1209:0003: the console at
interfaces 0-1, the network at 2-3, each behind an interface association descriptor, device class EF/02/01). It is the console
when given `resource/system` and the network when given an `ethernet` channel. Build and test:

```
cargo test --manifest-path dross/Cargo.toml -p dwc3d
cargo build --manifest-path dross/Cargo.toml --release --target aarch64-unknown-none -p dwc3d --features native --bin dwc3d
```

**Nothing here has been seen working on a phone.** The tests run the driver against a fake written from our reading of Linux's
driver, so a pass shows the driver agrees with that reading, and no more. Sources are pinned in [PROVENANCE.md](PROVENANCE.md).

## Layers

| File | Does |
| --- | --- |
| `controller.rs`, `regs.rs` | Takes over the core, reads the event buffer, sends endpoint commands |
| `trb.rs`, `layout.rs` | TRBs, rings in Linux's layout (TRBs back to back, one link TRB at the end), and where everything sits |
| `gadget.rs`, `descriptors.rs` | EP0's control stages (an OUT data stage for ACM's line coding), chapter 9 and class requests |
| `ecm.rs` | Bulk transfers both ways, zero-length packets, ECM's link notifications; a byte stream for ACM |
| `console.rs` | Kernel log lines to the host once a host program has the port open (DTR) |
| `oeth.rs` | The OETH front end, over a `Channel` |
| `qcom.rs` | The `dwc3-qcom` wrapper and the QUSB2 PHY's own registers |
| `native.rs`, `main.rs` | Leases, SMMU bank, DMA memory, mappings and the serving loops on dross |
| `tests/fake/` | The fake controller, a scripted host and a stand-in for netd |

## On the phone

The kernel's USB power profile (7, `qcom_platform::usb`) votes the rails and bus, powers the domain, pulses the controller and PHY
resets, sets the rates and turns the branches on. Then `native.rs`:

1. installs the Apps/UFS SMMU domain if it was given the UFS grants (the USB bank goes beside it). With
   `%ufs-domain=OWNER` another process installs it instead (phone-modemd in the shell): step 3 waits up to 5 s for it,
   then installs it here with the same grants, so the console comes up even when that process does not;
2. takes the USB lease, maps the core, wrapper and PHY pages (the kernel refuses them without the lease);
3. creates the controller's private Apps SMMU bank for stream 0x740 (the kernel requires the lease and a halted core) and one
   Normal non-cacheable allocation for everything the controller reads or writes, so there is no cache maintenance to get wrong;
4. selects UTMI as the pipe clock and forces VBUS valid in the wrapper, as Linux does for this peripheral-only port;
5. attaches, writes the handed tree's `qcom,qusb-phy-init-seq` (the kernel admits only the three stock sequences: base,
   enchilada and fajita), checks the PLL, and sets Run/Stop.

Without VBUS sensing an unplug raises no disconnect event: it looks like a suspend, and a replug starts with a USB reset.

## The console

With no `ethernet` channel the driver is the console. It needs these init.conf arguments, as the image tool passes them
(`tools/capture-console-image.py`):

```
native-check dwc3d 0 @resource/qcom-ufs-power=resource/qcom-ufs-power @resource/qcom-ufs-dma=resource/qcom-ufs-dma
  %qcom-ufs-dma-group=$qcom-ufs-dma-group @resource/qcom-usb-power=resource/qcom-usb-power
  @resource/qcom-usb-dma=resource/qcom-usb-dma %qcom-usb-dma-group=$qcom-usb-dma-group
  @resource/qcom-usb-core=resource/qcom-usb-core @resource/qcom-usb-qscratch=resource/qcom-usb-qscratch
  @resource/qcom-usb-phy=resource/qcom-usb-phy %qcom-usb-phy-seq=$qcom-usb-phy-seq @resource/system=resource/system
  %usb-until-ms=12000
```

It reads the kernel log with `LOG_READ` from the oldest record kept, so it carries every program's lines, including ones logged
before it started, as dmesg-style text. Another image can carry its log the same way by adding this line as an early `native`
line, provided nothing else in it holds the USB or (unless the UFS grants are left out) the UFS lease. At `usb-until-ms` on the
boot clock (at most 13000, before the probe watchdog's bark) it gives the host 300 ms to read what is queued, leaves the bus and
exits. Lines on the screen start `usb:`; the last is `usb: PASS console ...` or `usb: FAIL ...` with what the host did.

On the Mac, run `python3 dross/phone/usb_console.py --out FILE` before the boot; with the network, also
`python3 dross/phone/usb_host.py --key IMAGE/phone-client --out FILE.json` (the check image's own key), which records the interface macOS makes, when it
gets an address, a ping6 to the phone's link-local address and one `ssh` to 169.254.64.2. It waits for 1209:0002, opens its
`/dev/cu.usbmodem*` with DTR set and saves the text. It needs no administrator rights.

## Normal use

`%usb-stay=1` is for a phone in normal use (`phone/WATCHDOG.md`, "Normal use"): no `usb-until-ms` and no USB session, since nothing has to keep the boot alive. The
device stays on the bus for as long as the phone is up, serves the console to whichever host opens it, and restarts
after a recoverable error without a limit. With no VBUS sensing an unplug looks like a suspend and a replug starts with
a USB reset, so a host that comes back enumerates the device again. That path has only run against the fake.

## A dev session

`tools/capture-console-image.py --unix dross/unix/target/aarch64 --network --session-ms 600000` builds an image that stays
up for 10 min while a host drives the bus: the console, the network, Dropbear behind `tcp6-relay` on the phone's IPv6
link-local address, and the kernel's USB session (it feeds the probe watchdog only while the controller shows the host's
frames moving; 10 min is the kernel's cap). Before booting it, on the Mac:

```
python3 dross/phone/usb_console.py --out results/.../usb/console-N.log
python3 dross/phone/usb_host.py --key ~/.config/dross/oneplus-6t/phone-client --out results/.../usb/shell-N.json --shell
```

The second prints the `ssh -6 ... root@fe80::64:72ff:fe6f:7373%enN` command and opens a shell on the phone. Unplugging
the cable, or the Mac sleeping, ends the session within about 18 s; otherwise the phone reboots to Android when the
session span ends. macOS keeps a network service for the device ("dross console and network"); leave it to macOS.

## Choices that need a phone to confirm

**ACM before ECM.** A serial port needs no addresses on either end and macOS binds it with the built-in AppleUSBACM
(`AppleUSBACMControl1` matches interface 2/2/1). The device holds the log until DTR, as TinyUSB's `tud_cdc_connected` does, so
a host driver that reads before any program opens the port can't drop it.

**ECM, not NCM, for the network.** macOS 27 ships both. Its `AppleUserECM.dext` matches an interface of class 2/6 and finds the
data interface through a union descriptor. The device sends NETWORK_CONNECTION, then its speed, each time the data interface
opens; one forum report says a Mac shows "Not connected" without them (`results/oneplus-6t/usb/macos-drivers.txt`).

## Grants

| Name | Meaning |
| --- | --- |
| `@resource/qcom-usb-power` | The kernel's USB power profile (7) |
| `@resource/qcom-usb-core` | Core registers, `0x0a600000`, `0xd000` bytes; mapped only by the lease holder |
| `@resource/qcom-usb-qscratch` | The page holding the wrapper, `0x0a6f8800` |
| `@resource/qcom-usb-phy` | QUSB2 PHY page, `0x088e2000` |
| `@resource/qcom-usb-dma`, `qcom-usb-dma-group` | The controller's private Apps SMMU bank |
| `qcom-usb-phy-seq` | The handed tree's PHY init sequence, `VALUE@OFFSET,...` |
| `@resource/system` | Console: `LOG_READ` |
| `@ethernet` | Network: OETH v1 service channel |

It polls every 1 ms, as `rv-net` does; the core's interrupt is INTID 165.

## Not implemented

USB host, role switching, SuperSpeed and full speed: a host at full speed can enumerate the device but not configure it. LPM,
remote wakeup and test modes. Anything typed on the console is counted and dropped. The trim fuse.

## The fake

It models registers, endpoint commands, a TRB cache that only looks at memory on Start and Update Transfer, and events gated by
DEVTEN and DEPCFG. The memory is non-cacheable, as on the phone; the CPU rewriting a TRB the device has fetched is a violation.
Anything Linux's driver takes care never to do fails the test, and `[inference]` in its comments marks what we guessed.
