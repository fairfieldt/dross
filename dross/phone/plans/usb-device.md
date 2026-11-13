# USB as a device (network link and SSH over USB): development plan

Written 2026-11-12. Baseline: webb3/f84ee13a41 at 01fea7fa.

## 1. Summary

The OnePlus 6 has one USB Type-C port. Behind it is one Synopsys DWC3 controller and one
high-speed (480 Mbit/s, "HS") PHY, Qualcomm's QUSB2. The SuperSpeed pins are not used on this
phone. The same cable to Pinkerton (a Mac Studio) carries `fastboot` and `adb` for every test.

The aim is to make the phone appear to the Mac as a USB Ethernet adapter (CDC-ECM, the USB class
for Ethernet over two bulk endpoints), run the existing network stack and Dropbear SSH server
over it, and so give the port its second output channel (the kernel log as text) and a shell that
can outlive the 18 s boot.

A device-mode driver, `dwc3d`, already exists. It was written for the 6T before any phone
existed and has only met a fake controller. The network stack (`unix-netd`), the Unix layer
(`unixd`) and Dropbear run on other Dross platforms; none has run on the phone. The work is
mostly: a kernel power profile and a private SMMU context for the controller (the pattern UFS,
GPU and WLAN use), replacing `dwc3d`'s two stubs with them, first contact with real silicon, the
Mac side, and a watchdog rule that lets a session run for minutes.

- **Hardest part:** the first enumeration. Controller, PHY tuning, clocks, rails and DMA must all
  be right at once, with the screen as the only output and 18 s per boot. The stages below split
  it so each boot can fail in only one way.
- **Biggest unknown:** the Mac. Nothing has ever been plugged into macOS's ECM driver from this
  code. Whether it binds, brings the interface up, and how long it takes to get an IPv4 address
  with no DHCP server on the link are all unmeasured.

## 2. Definition of done

On the phone, five boots in a row, with no manual step on the phone or the Mac:

1. Within the boot, Pinkerton sees a high-speed USB device `1209:0001` and a new Ethernet
   interface with link up.
2. `ssh` from Pinkerton to the phone runs a command and returns its output and exit code.
3. A read of `/dev/kmsg` over SSH returns the kernel log, and the stage's result lines in it are
   the same lines the camera shows.
4. 32 MiB of random data sent over one SSH connection is hashed on the phone and the SHA-256
   matches; 32 MiB read back over SSH matches too. Throughput in MiB/s is recorded, not gated.
   (A RAM file on Dross stops at 8 MiB, `dross/unix/test.py:75-77`, so the 32 MiB is streamed
   through `sha256sum` and read from a read-only file in the image; one 8 MiB file is also written
   to `/tmp`, read back and compared.)
5. The session ends by `reboot` over SSH, the controller stops cleanly, and stock Android with
   authorized ADB returns.

Once, not five times: a session stays usable for 10 minutes with the watchdog armed; and a
session that nobody ends is ended by its cap and Android returns unaided.

Out of scope: USB host mode and OTG; role switching; Type-C orientation and CC handling;
SuperSpeed; USB Power Delivery and charge-current negotiation (battery plan); VBUS detection
through the PMIC; EUD (Qualcomm's debug hub in front of the PHY); NCM, RNDIS, ADB or fastboot
protocols on the Dross side; suspend/resume and LPM; a Linux host; an interrupt-driven driver
unless a measurement asks for it; a writable root on UFS.

## 3. Baseline

### 3.1 What exists

| Area | State | Evidence |
|---|---|---|
| `dwc3d` core, EP0, ECM, OETH front end | Host-tested against a fake: 12 unit + 70 driver tests; 115 register constants compared with Linux; mutation sweep | `dross/user/dwc3d/`, `results/oneplus-6t/usb/test-run.txt`, `register-check.txt`, `mutation-sweep.txt` |
| `dwc3d` on Dross | Builds; stops before mapping anything: `NoDma` and `NoSoc` return errors | `dross/user/dwc3d/src/native.rs:65,95,146-150` |
| `dwc3d` Qualcomm layer | Wrapper, QUSB2 table, GCC sequence from Linux; checked for order only | `dross/user/dwc3d/src/qcom.rs` |
| OETH (Ethernet frames over a channel) | In use by virtio, xHCI ECM, RV | `dross/unix/ethernet/PROTOCOL.md` |
| `unix-netd` (Netstack3) | Static IPv4, DHCP client, IPv6 link-local; Unix sockets are IPv4 only | `dross/netstack3/netd/README.md:22-26,75` |
| Dropbear + BusyBox under `unixd` | Built for aarch64; SSH with 32 MiB transfer passes on QEMU virt; runs on M2 and Deck | `dross/unix/build.py`, `dross/aarch64/test-virtio.py:104-131`, `dross/aarch64/apple/desktop.py:73-74` |
| Root archive in RAM | `init` hands `module/rootfs.tar` to `unixd` | `dross/user/init/src/main.rs:53` |
| Kernel log over a file | `unixd` serves `/dev/kmsg` | `dross/user/unixd/src/compat/linux/fs.rs:166,999` |
| Kernel power profiles | UFS 1, GPU 2, MSS 3, touch 4/5, ADSP 6 through syscall 151 | `dross/kernel/src/platform/aarch64/qcom_power.rs:28-36` |
| Apps SMMU private contexts | UFS (handoff), WLAN (private bank chosen from a snapshot) | `.../smmu.rs:97-131`, `.../smmu_wlan.rs:42-81` |
| Non-coherent DMA memory | Syscalls 117, 119; `DmaSpace::platform`, `alloc_noncached` | `dross/abi/src/lib.rs:20-25`, `dross/user/rt/src/pci.rs:388,516` |
| Watchdog pet rule | Touch poll (60 s) and a modem session span (cap 30 min) exist; the modem span has no caller yet | `.../qcom_watchdog_runtime.rs:36-63,264,298-308,787` |
| Apps SMMU state at handoff | Read on this phone: no valid entry matches stream `0x740` | `results/oneplus-6/port-20261111/smmu-inventory-1/observations.json` |
| macOS drivers on Pinkerton | ECM (DriverKit and kext), NCM, CDC composite present on macOS 27.0.1; nothing was plugged in | `results/oneplus-6t/usb/macos-drivers.txt` |
| Host tools | `record_boot.py` sends one image and waits for ADB | `dross/phone/record_boot.py` |

### 3.2 What is missing

- **Any USB device-mode support in the kernel for this phone.** Searched `dross/kernel/src` for
  `usb`, `dwc3`, `qusb`, `a600000`, `88e2000`, `0x740`: only Apple's DWC3 host
  (`devices.rs:227-230`). No power profile, no FDT admission, no grants, no SMMU group.
- **A model to test against.** The QEMU phone board treats `0x088e2000` as unimplemented
  (`dross/phone/qemu/probes/test.py:431-435`).
- **Any phone run of `unixd`, BusyBox, `unix-netd` or Dropbear.** Searched every
  `observations.json` under `results/oneplus-6/port-20261111/` for those names: not found.
- **A phone image recipe with a root archive.** `dross/unix/stage-hw.py` copies x86-64 binaries.
- **A long session.** `allow_modem_service` has no caller outside tests; #2035 is adding it.
- **A host procedure.** Nothing finds the new interface, gives it an address or runs `ssh`, and
  `record_boot.py` stops filming at 100 s and stops waiting at about 80 s (lines 36-43, 73-90).
- **`PROVENANCE.md` for `dwc3d`.** The sources are named in comments only.
- `dross/user/usbd` and `usb-nettest` are the host-mode (xHCI) driver and its test. They are not
  device-mode code; `usb-nettest`'s raw-frame style is reusable.

## 4. How it works on this phone

Sources: **[S]** stock tree `results/oneplus-6/port-20261111/wifi/rfsa-inputs/stock-input.dtb`
(decompile it; node and property named); **[M]** mainline v6.12 tree `mainline-input.dtb` beside
it and `results/oneplus-6t/experiments/linux/upstream-master/sdm845-oneplus-common.dtsi`;
**[L]** Linux v6.12; **[R]** OnePlus kernel at `1f584f0f` (section 12). Status: **V** verified
(read in the source), **R** reported, **U** unconfirmed.

### 4.1 Controller, PHY and wiring

| Fact | Value | Source | |
|---|---|---|---|
| Controller | DWC3 at `0x0a600000`, core registers to `+0xcd00`; Qualcomm wrapper ("QSCRATCH") at `0x0a6f8800`, `0x400` | [S] `ssusb@a600000` `reg`, child `dwc3@a600000`; [M] `usb@a6f8800`; [L] `dwc3-qcom.c:43-44` | V |
| Core interrupt | SPI 133 = INTID 165, level | [S] `dwc3@a600000` `interrupts = <0 0x85 0>`; [M] same | V |
| SMMU stream | Apps SMMU, ID `0x740`, mask 0. Stock runs it in stage-1 bypass | [S] `iommus = <.. 0x740 0>`, `qcom,smmu-s1-bypass`; [M] same ID | V |
| HS PHY | QUSB2 v2 at `0x088e2000`, `0x400` | [S] `qusb@88e2000`; [M] `phy@88e2000` | V |
| Speed | High speed only. Stock pairs the HS PHY with a no-op PHY and sets `maximum-speed = "high-speed"`; mainline removes the USB 3 PHY: "the device only supports USB2" | [S] `usb-phy = <qusb_phy0 usb_nop_phy>`; [M] dtsi 924-946 | V |
| Role | Device only in mainline (`dr_mode = "peripheral"`); stock switches roles through the PMIC's PD PHY | [M] dtsi 934-938; [R] `enchilada.dtsi` | V |
| VBUS | No sensing without the PMIC. Linux forces "VBUS valid" in the wrapper for a peripheral-only port; `dwc3d` does the same | [L] `dwc3-qcom.c:119-126,810`; `dwc3d/src/qcom.rs:132-134` | V |
| D+/D- switch | A switch routes the data pair to OnePlus's fast-charge chip; its selects are TLMM GPIO 37 and 51. Which level routes to the SoC | [R] `enchilada.dtsi:628-634,754-779` | V / U |
| Orientation | Not needed for HS: a Type-C receptacle carries the USB 2 pair on both sides | Type-C specification | R |
| Trim fuse | HS TX trim at QFPROM `0x784000+0x1eb`, bits 1-4 (mainline); stock reads the same bits through `0x7801e8`, 3 bits from bit 25 | [L] `sdm845.dtsi:1215-1224`; [S] `qusb@88e2000` `reg`, `qcom,efuse-*` | V |

**PHY tuning differs between stock and mainline, and the phone uses stock's.** The base stock
tree has the same tuning as mainline. OnePlus's own tree for this board then overrides four
registers (table in 11.2). The installed overlay is entry 5, project 17819, hardware 22
(`dross/phone/ENCHILADA.md:227`), which is `enchilada-pvt-v2.1-overlay.dts` in [R] and includes
that override. A kept copy of that overlay,
`results/oneplus-6t/firmware/extracted/11.1.2.2/dtbo/entry-09.dts` (its binary has the SHA-256
recorded for the phone's entry 5 in `results/oneplus-6/port-20261111/touch/ownership/
geni-overlay-lineage-4.json`), carries the same four values and `qcom,overwrite-bias2-disable`
at lines 5188-5189: **V**. Stage 2 still prints what the handed tree holds. Mainline's values
are **R** to work on this phone under Linux.

### 4.2 Power, clocks, resets

| Item | Value | Source | |
|---|---|---|---|
| Rails | PM8998 L1 0.88 V (PHY core), L12 1.8 V (PHY PLL), L24 3.088 V (D+/D- driver) | [S] `qusb@88e2000` `vdd`, `vdda18`, `vdda33` supplies; [M] dtsi 329-390, 948-953 | V |
| Rail sharing | L1 is already voted at 880 mV by the UFS profile; L24's parent `bobb1` by UFS and touch | `dross/user/qcom-platform/src/ufs.rs:64-69`, `geni.rs:158` | V |
| Power domain | `USB30_PRIM_GDSC`, GCC `0xf004`; status in the next word | [S] `qcom,gdsc@0x10f004`, `qcom,poll-cfg-gdscr`; [L] `gcc-sdm845.c:3446-3452` | V |
| Clocks | Five GCC branches for the controller, one for the PHY's register bus, two rate generators (11.1) | [L] `gcc-sdm845.c`; [M] `usb@a6f8800` `clocks` | V |
| Master clock rate | Mainline asks 150 MHz, which is not in Linux's table (33.3, 66.7, 133.3, 200, 240 MHz); `dwc3d` programs 200 MHz. Stock uses 66.67 MHz at high speed | [L] `gcc-sdm845.c:995-1001`; `dwc3d/src/qcom.rs:203-205`; [S] `qcom,core-clk-rate-hs`; [R] `dwc3-msm.c:2790-2797` | V |
| PHY reference | Single-ended; Linux enables no clock for it. The crystal vote (`xo.lvl`) is held by the UFS profile | [L] `phy-qcom-qusb2.c:334-346`; `ufs.rs:39` | V |
| Resets | `GCC_USB30_PRIM_BCR` `0xf000`, `GCC_QUSB2PHY_PRIM_BCR` `0x12000` | [L] `gcc-sdm845.c:3881,3888` | V |
| Bus votes | Linux votes two paths (240/700 MB/s to memory, 40 MB/s for registers). Walking them in Linux's table gives BCMs SN11, SN0, SH0, MC0, ACV and CN0. The UFS profile already keeps all but SN11 at the boot floor | [L] `dwc3-qcom.c:48-53,265-276`, `interconnect/qcom/sdm845.c`; `ufs.rs:96` | V; SN11 list U |

That Linux needs these does not prove the phone lacks them at handoff. What is on at handoff is
not known (4.3).

### 4.3 What the bootloader leaves

- **Controller: expect it stopped.** In the 6T's ABL of the same OxygenOS release, `fastboot
  boot` stops USB before starting the kernel, and the USB driver has an exit-boot handler
  (`results/oneplus-6t/firmware/abl-findings.md:95,145`). This phone's ABL is a different build
  (`results/oneplus-6/boot-20261111/abl-comparison.json`), so this is **U** here. It agrees with
  the host: every run's `return.json` has `usb_drop_observed: true`.
- **DMA: nothing to inherit.** After `fastboot boot`, the Apps SMMU has valid stream entries only
  for `0xa0`, `0xc0`, `0xe0` and `0x100`; none matches `0x740`; and its control word
  `0x002f0406` has the bit set (bit 10, `USFCFG` in [L] `arm-smmu.h:33`) that makes an unmatched
  stream fault (`smmu-inventory-1/observations.json`; **V** as read, effect **U** because no USB
  DMA has been tried). The controller's first memory access will fault until the kernel gives
  stream `0x740` a context.
- **Rails, power domain, clocks, PHY: unknown.** Nobody has read them. Stage 2 does.

So inheriting a running controller is not viable, and `dwc3d`'s "skip `power_up` and `phy_up`"
path has no use on this phone. At most the power state is inherited, and the plan does not
depend on it: the profile votes and enables everything itself, as the UFS profile does.

### 4.4 Charging

Under Android on this Mac port the phone reports USB power with a 500 mA, 5 V limit
(`results/oneplus-6/boot-20261111/battery-before.log`; **V**). Under Dross nothing programs the
charger; whether the battery charges, holds or drains during a session is **U** and belongs to
the battery plan. This plan only measures it (Stage 7) and writes nothing to the charger.
`dwc3d` declares 500 mA in its configuration descriptor (`descriptors.rs:92-93`).

### 4.5 The Mac

Pinkerton is a Mac Studio (Mac15,14) on macOS 27.0.1. `AppleUserECM.dext` matches an interface
of class 2, subclass 6 and finds the data interface through a union descriptor, which is what
`dwc3d` presents (`macos-drivers.txt`; `descriptors.rs:86-104`; **V** as a reading of match
tables). Reported by others, not tested here: macOS shows an ECM device as "Not connected" unless
it sends the NetworkConnection notification (`dwc3d` sends it); with no DHCP server the interface
ends up with a self-assigned `169.254.x.y` address after a delay. The length of that delay,
whether a service's manual settings persist across re-plugs of the same adapter address, and
whether `ssh` needs to be bound to the interface are all **U**.

`adb` and `fastboot` find devices by the phone's serial. The Dross device has other IDs and no
ADB interface, so `record_boot.py`'s wait (lines 73-90) cannot mistake it for a returned phone.

## 5. Constraints

- **Every boot is finite.** With `--probe-watchdog` the guard is 15 s bark, 18 s bite, and only a
  guarded operation's owner may pet (`dross/phone/WATCHDOG.md`). A new power profile is refused
  without that guard (`dross/user/qcom-platform/BROKER.md`). Enumeration and a frame exchange fit
  in one boot; a 32 MiB transfer does not (other Dross SSH paths measured 2-11 MiB/s).
- **Shared controls stay in the kernel.** GCC, RPMh and the SMMU are written only by fixed
  profiles. `dwc3d` may hold only the controller, wrapper and PHY pages.
- **A register read with its clock off can hang the phone** (`touch-cold-1` took a deferred
  SError). Core and PHY registers are read only after the kernel has seen the power domain and
  clocks on.
- **Never reset the SMMU, never sweep.** The USB context is added beside the others; the register
  list in 11.1 is the whole list.
- **Private Apps SMMU banks exist only after the Apps/UFS domain is installed**
  (`smmu.rs:198-206`, `smmu_wlan.rs:62-66`). Every USB boot therefore also runs the UFS handoff.
- **The kernel's cache sync works in 128-byte units** (`abi/src/lib.rs` `dma::sync::ALIGN`);
  `dwc3d` lays its memory out in 64-byte lines (`dma-memory/src/lib.rs` `CACHE_LINE`).
- **Image limit 83.49 MiB** (`dross/phone/README.md:69`) and 44 modules. USB images carry no
  modem firmware.
- **The cable is also the recovery path.** Dross must never present the phone's ADB serial, an
  ADB or fastboot interface, or stay attached after its session ends.
- **Nothing manages the battery.** Sessions have a hard cap.
- **Project rules:** no option without a measured benefit; failed experiments are removed.
  Screen text stays short.

## 6. Design

| Piece | Where | New or changed | Purpose |
|---|---|---|---|
| USB power plan | `dross/user/qcom-platform/src/usb.rs` | new | Pure, host-tested list: rails, BCMs, power domain, resets, rates, branches, in order |
| Profile 7 `USB` | `kernel/.../qcom_power.rs`, new `qcom_usb_power.rs` | new | Runs the plan under the guard through syscall 151; holds it until reset |
| FDT admission and grants | `kernel/.../qcom.rs` | changed | Admit the exact stock nodes; publish `resource/qcom-usb-power`, `-regs`, `-phy`, `-dma` and read-only GCC pages for inventory |
| SMMU group for `0x740` | `kernel/.../smmu.rs`, `smmu_wlan.rs` | changed | A second private Apps bank, owned by a user process that holds the USB lease |
| Session pet kind | `kernel/.../qcom_watchdog_runtime.rs`, one syscall | new, on #2035's rule | Lets a USB session outlive 18 s, with a cap |
| `dwc3d` platform glue | `dross/user/dwc3d/src/native.rs`, `qcom.rs` | changed | Lease, DMA space and grants replace `NoSoc`/`NoDma`; GCC code leaves the driver |
| `dwc3d` ring layout and PHY table | `trb.rs`, `layout.rs`, `qcom.rs` | changed | Linux's ring layout on uncached memory; stock tuning |
| `dwc3d` provenance | `dross/user/dwc3d/PROVENANCE.md` | new | Pin every Linux and OnePlus file, as `driver/qcom-geni/PROVENANCE.md` does |
| Inventory check | `dross/user/qcom-platform/src/bin/` | new | Stage 2's read-only report |
| Frame check | `dross/user/usb-nettest` (new mode) | changed | Raw frames both ways without `netd` |
| Phone Unix image | `dross/phone/stage_unix.py` | new | Root archive (BusyBox, Dropbear, keys), modules, `init.conf` |
| Host side | `dross/phone/usb_host.py`; `record_boot.py` | new; changed | Find the interface, record it, run `ssh`; a `--during` command and longer bounds |

**Who writes what.** The kernel profile does everything in GCC and RPMh: votes L1, L12, L24 and
SN11 (the rest are already held), power domain on, controller reset pulse, both rates, the five
branches, the PHY bus clock and the PHY reset pulse. It takes no operands and never powers down.
`dwc3d` then does what lives in its own pages: clock select and VBUS override in the wrapper,
core attach, the PHY table and power-up, the PLL check, then start. The PHY reset moves ahead of
the wrapper writes compared with Linux; it only returns the PHY to defaults, and the table is
written afterwards as in Linux. `dwc3d`'s `Soc` trait shrinks to delays and the trim value, and
its `Gcc` half moves, with its tests, into `qcom-platform/src/usb.rs`. Keep `dwc3d` under
`dross/user/`: it is already a `no_std` library with a fake and host tests, and a move to
`driver/` changes nothing.

**SMMU.** Add `Master::Usb` with scope controller `0x0a600000`, stream `0x740`, mask 0, and
choose its entry, bank and VMID the way `choose_wlan` does. Two things differ from WLAN. The
owner is a user process, so admission must be "the Apps/UFS domain is installed and healthy, and
the caller owns the USB lease" in place of `apps_profile_owner` (`smmu.rs:892-903`), which
requires the caller to own the UFS lease. And quiescence must be read from the controller: the
bank is installed only while the core reports halted (`DSTS` bit 22) and the power domain and
branches are on. These files belong to #2020; agree the change before writing it.

**Memory.** Put all of `layout::BYTES` (about 72 KiB) in one `alloc_noncached` allocation. The
CPU then has no cached copy, `flush` and `invalidate` become barriers, and the 64 against 128
byte mismatch disappears. It also removes the reason for `dwc3d`'s one-TRB-per-cache-line ring,
which rests on an inference that the controller accepts a link TRB after every TRB. Switch the
ring to Linux's layout (one link TRB at the end) in the host stage, so the first hardware boot
does not also test that inference. Move frame buffers to cached memory only if Stage 8's
throughput shows a need.

**PHY tuning and clock.** Use the stock values (11.2) once Stage 2 confirms the handed tree
carries them; they are the maker's tuning for this board. If the tree shows something else, use
what it shows. Keep one table, not a switch; mainline's values are the documented fallback if
enumeration is unreliable. Skip the trim fuse at first (Linux falls back to the board value when
it reads zero); add the fuse only with a read-only stage of its own. Keep the master clock at
200 MHz, record what the bootloader left, and add no option.

**Polling.** Keep the 1 ms poll. Wire INTID 165 only if a measurement shows the poll costs
throughput or power that matters.

**Addresses.** The phone uses a fixed link-local address, `169.254.64.2/16`, no gateway, and
Dropbear binds to it only (`-s`, keys only). On the Mac, a new interface defaults to DHCP and
should fall back to a self-assigned address in the same `/16`, which needs no setup and no
administrator rights but takes an unknown time. If Stage 7 measures a delay that hurts, there are
two remedies: set the Mac's service for this adapter to `169.254.64.1/255.255.0.0` once (the
user's decision, 10.2), or add a small DHCP responder on the phone. Build the responder only if
the first is declined and the delay is shown to matter. IPv6 would need no addresses at all, but
Unix sockets on Dross are IPv4 only, so SSH cannot use it. Both ends keep fixed adapter addresses
(`02:64:72:6f:73:73` on the phone, `06:...` on the host, `descriptors.rs:30-48`) so the Mac
sees the same adapter each boot.

**Sessions and the watchdog.** A finite boot can prove enumeration and frames. SSH needs more
than 18 s, so it needs #2035's rule: a pet belongs to the operation in flight, comes only after
proven progress, and stops at a span fixed at admission. The slice this plan needs is one more
kind, `UsbSession`: the span comes from a `/chosen` value set by the image builder and is refused
above a cap; a step is one fixed syscall made by the USB lease owner after a completed poll pass;
and the kernel itself reads `DSTS` and pets only if the link is on and the start-of-frame
counter (bits 3-16, [L] `core.h:525-526`) moved since the last pet, which only a live host
causes. If `dwc3d` dies, the Mac goes away or the cable is pulled, pets stop and the phone
returns to Android within about 24 s (the measured stall-to-blank time). The image's `init.conf`
ends the session with `reboot` shortly before the span ends, so the bite is the fallback and not
the normal exit. For the host: use `ServerAliveInterval`, treat a vanished interface as the end
of the session, and keep everything a test needs from the phone in files it fetches before the
end.

**What a session gives other work.** `ssh ... cat /dev/kmsg` returns the kernel log as text, so
a stage's result lines no longer need the camera; the screen stays the fallback and the witness.
Other tasks should not depend on the link until Stage 8 passes.

## 7. Work plan

Each phone stage prints its result lines last, starting `usb:`. Boots are batched per stage in
one `oneplus6` lease. Total: about 23 boots.

**Stage 0. Reference under stock Android (no Dross boot, one short lease).** Record what the Mac
reports for the phone as an ADB device and as a fastboot device (speed, current, IDs) with
`ioreg` or `system_profiler`; `adb shell dumpsys usb` and `dumpsys battery`. Optionally try
`adb shell svc usb setFunctions ncm` (the stock kernel has NCM, `stock-kernel-config.log`;
whether OxygenOS exposes it is **U**): if an interface appears, time how long macOS takes to
create it and to self-assign an address, then restore with `svc usb setFunctions`. Do not retry
if refused. Exit: a host record showing 480 Mb/s, and the address delay or "not available".

**Stage 1. Host-only work (start at once; no phone).**
1. `qcom-platform/src/usb.rs` with tests for order, canonical rail words shared with UFS, and
   every failure path; run the existing `tools/check-kernel-power.py` harness over the profile.
2. SMMU: `Master::Usb` and the generalised private-bank choice, tested on the SMMU model with the
   phone's recorded namespace (`smmu-inventory-1`) as input: it must pick a free entry and bank
   and leave every other row unchanged.
3. `dwc3d`: Linux ring layout; uncached memory; stock PHY table; grant names; mutation sweep and
   `check_regs.py` rerun; add fake-host cases for descriptor reads while traffic flows; re-audit
   `controller.rs` against v6.12 `dwc3_core_init`; write `PROVENANCE.md`.
4. Watchdog kind with model tests (span, cap, no pet without counter movement).
5. Frame-check mode, `stage_unix.py`, `usb_host.py`, `record_boot.py` changes, each with a test
   against a fake. On QEMU virt, run the phone's `init.conf` shape (root archive in RAM, static
   link-local address, Dropbear bound to it) over virtio-net.

Exit: all host tests pass; the QEMU run completes the 32 MiB streamed transfer.

**Stage 2. Read-only inventory (2 boots).** A check process with read-only grants prints, in
this order and naming each page before its first read: the handed tree's `ssusb` and `qusb`
nodes (status, speed, the 18 tuning pairs); GCC power domain, resets, branches and both rate
words (11.1); then, only if the domain and the needed branches read on, `GSNPSID`, `DCTL`,
`DSTS`, the event buffer address and size, the three wrapper words, and the PHY's power, PLL
status and tuning bytes; the Apps SMMU matches for `0x740` (`apps_stream_matches`). Second boot
repeats. Exit: two identical reports; Android returns. This answers 4.3 and fixes the PHY table.
Stop and replan if any page read resets the phone.

**Stage 3. Unix on the phone (2 boots; parallel with 2 and 4).** Boot `unixd`, `unix-netd` with
no link, BusyBox and Dropbear from the root archive; run `dbclient` to `127.0.0.1` and one
command. Exit: `usb: unix ok, loopback ssh ok`. This removes Unix-layer faults from later stages.

**Stage 4. Power and attach, no connection (3 boots).** UFS handoff, then profile 7, the SMMU
bank, the wrapper, core attach, PHY up; do not set Run/Stop. Exit:
`usb: lease ok bank=N id=5533xxxx pll=1 halted=1`, the same on a second boot. The third boot is
spare for one fix. Failure lines name the step.

**Stage 5. Enumerate (3 boots).** Start the controller; no `netd`. `usb_host.py` records the
device and interface. Exit, twice in a row: phone prints `usb: configured hs t=...ms`; the Mac
shows `1209:0001` at 480 Mb/s and an interface whose address ends `06:64:72:6f:73:73`; the
controller stops and Android returns.

**Stage 6. Frames both ways in a finite boot (3 boots).** The frame check waits for link up,
counts frames from the host (macOS sends some unasked), sends 20 frames (an IPv6 echo request
to all nodes each time) and records any reply. Exit, twice: `usb: link up rx>=1 tx=20`, and
the Mac's input packet count for the interface rose by at least 20. An echo reply is recorded,
not required.

**Stage 7. A long session and SSH (4 boots; needs #2035's rule).** Full graph: UFS handoff,
`dwc3d`, `unix-netd`, Dropbear, span 120 s. Host: wait for the interface, time link-up to
address to first successful `ssh`, run `uname -m`, fetch `/dev/kmsg`, `reboot`. One boot holds an
interactive session for 10 minutes (span 660 s) with `dumpsys battery` before and after under
Android. One boot is left alone to end by its cap. Exit: the three times; the log text matches
the screen; the cap boot returns to Android unaided.

**Stage 8. Transfer and repeatability (6 boots).** Five boots in a row do the whole of section
2; one spare. Exit: five `PASS` records with matching SHA-256 both ways and MiB/s. Then update
`ENCHILADA.md` and `dwc3d/README.md`, and remove whatever the measurements did not support.

Parallel: Stage 1 with everything; 0, 2 and 3 with each other; 4 to 8 are a chain.

## 8. Tests and evidence

| Level | What | Command or tool |
|---|---|---|
| Host | `dwc3d` unit and driver tests, mutation sweep, constants against Linux | `cargo test -p dwc3d`; `results/oneplus-6t/usb/mutation_sweep.py`, `check_regs.py` |
| Host | Power plan, profile custody | `cargo test -p qcom-platform --lib`; `tools/check-kernel-power.py` |
| Host | SMMU choice on the recorded namespace; watchdog kind | kernel model tests beside `smmu_model.rs`, `qcom_watchdog_runtime_tests.rs` |
| Host | Host scripts against fakes | `python3 phone/test_usb_host.py` (new) |
| QEMU | Phone-shaped Unix graph and transfer on virt | `aarch64/test-virtio.py network` (extended) |
| Phone | Stages 2-8 | `phone/build_enchilada.py --probe-watchdog --config ... --module ...`; `phone/record_boot.py --during 'phone/usb_host.py ...'` |
| Android | Before and after | `adb shell dumpsys battery`, `dumpsys usb` |

Each phone run records under `results/oneplus-6/port-20261111/usb-STAGE-N/`: source SHA and
image SHA-256; the camera film and the console frame with the result lines; `return.json`;
`observations.json`; the host's USB and interface records with times; for sessions, the `ssh`
transcript, the fetched kernel log, hashes, MiB/s and the battery readings. No Wi-Fi or
Bluetooth addresses of nearby devices appear in any of this; if a host record lists other
interfaces, keep only the phone's.

## 9. Working alongside other work

- **Depends on:** #2035/#2020's long-session rule (Stage 7 on; smallest slice: a kind with its
  own span and a kernel-checked progress test). The UFS handoff in every USB boot (#2020). No
  dependency on SPMI, TLMM, GENI or the modem. Stages 0-6 need none of the above except UFS.
- **Provides:** the network path and shell the brief assigns to this plan. The battery plan gets
  the Stage 7 readings. Later, a Type-C or charger plan can replace the forced VBUS.
- **Shared files:** `qcom.rs`, `qcom_power.rs`, `smmu.rs`, `smmu_wlan.rs`,
  `qcom_watchdog_runtime.rs`, `abi/src/lib.rs` (one syscall number; 137-143 are held for Wi-Fi,
  line 99), `user/qcom-platform`, `record_boot.py`. Keep each change small and land the kernel
  pieces through #2020. `record_boot.py`'s longer bounds are also what a GPS session needs; do it
  once.
- **Phone time:** about 23 boots in six batches, plus one 10-minute session.
- **Landing:** branch from `webb3/f84ee13a41`; host work can merge before any boot; #2020 merges.

## 10. Risks and decisions

### 10.1 Risks

| Risk | How it shows | What separates it | Response |
|---|---|---|---|
| A GCC, core or PHY read resets the phone | Stage 2 ends early, Android returns | The last page name on screen | Drop that page from the list; compare with [R] for a required clock |
| Rails or clocks do not come up | Stage 4 fails at a named step; `pll=0` | Step name; Stage 2's inherited state | Compare votes and order with [R] `dwc3-msm.c`, `phy-msm-qusb-v2.c` |
| SMMU context wrong | Stage 5: host sees nothing, or events never arrive; kernel prints a context fault | Fault line against none | Fix mapping; never fall back to bypass |
| PHY tuning or data-pair switch | Stage 5: no device on the Mac, phone shows no reset event | Stage 2's PHY bytes; a full-speed attach means tuning, nothing at all means path | Try mainline's table once; read GPIO 37/51 state read-only with the buttons plan's help |
| Ring or event handling differs from the fake | Enumeration starts and stalls | The last EP0 stage printed | Fix against Linux; add the case to the fake |
| macOS does not bind or says "Not connected" | Device listed, no interface or no link | `ioreg` shows the driver or not | Compare descriptors with a known ECM device; NCM only if ECM is shown unusable |
| Address takes too long | Interface up, `ssh` times out | Stage 7's times | Manual host setting or DHCP responder (section 6) |
| Session never ends | Phone stays in Dross | None needed | Cap, then bite; qualified in `watchdog-bite-1` |
| Dross device confuses ADB tooling | `record_boot.py` reports a return too early | `return.json` | Keep serial and interfaces distinct; never add an ADB interface |
| Battery drains in long sessions | Level falls across Stage 7 | Before/after readings | Shorter cap; hand numbers to the battery plan |

### 10.2 Decisions that are the user's

1. Whether to change Pinkerton's network settings once (manual address for this adapter; needs
   administrator rights), if the measured delay calls for it.
2. The session cap. Proposed: 30 minutes, the modem's cap, with the screen on and no battery
   management.
3. SSH identity: a key pair and host key made only for the phone, kept in
   `~/.config/dross/phone-ssh/`, root login by key. The RAM image carries the host key.
4. Whether to do one attended cable-pull during a session to see the dead-man path on hardware.

### 10.3 Open questions for the task

What the bootloader leaves on (Stage 2). Which level of
GPIO 37/51 routes data to the SoC. Whether SN11 is the only new bus vote. macOS's time to a
self-assigned address and whether `ssh` must be bound to the interface. Whether OxygenOS 11
offers NCM tethering for Stage 0. Whether `unix-netd` is ready quickly with its link down.
Whether the phone charges while Dross runs.

## 11. Reference

### 11.1 Registers (the whole list)

GCC base `0x00100000` ([S] `qcom,gdsc@0x10f004` for the domain; offsets from [L]
`gcc-sdm845.c`, line in brackets).

| Offset | Name | Use |
|---|---|---|
| `0xf000` | `GCC_USB30_PRIM_BCR` [3888] | controller reset, bit 0 |
| `0xf004`, `0xf008` | `usb30_prim_gdsc` and its status word [3446-3452] | power domain; ready is bit 16 of the second, as the UFS check in `smmu.rs:211` |
| `0xf00c` | `gcc_usb30_prim_master_clk` [2984] | branch |
| `0xf010` | `gcc_usb30_prim_sleep_clk` [3020] | branch |
| `0xf014` | `gcc_usb30_prim_mock_utmi_clk` [3002] | branch |
| `0xf018`, `0xf01c` | master rate generator, command and config [1004] | 200 MHz: GPLL0 main / 3 |
| `0xf030`, `0xf034` | mock UTMI rate generator [1026] | 19.2 MHz |
| `0x502c` | `gcc_cfg_noc_usb3_prim_axi_clk` [1337] | branch |
| `0x8201c` | `gcc_aggre_usb3_prim_axi_clk` [1184] | branch |
| `0x6a004` | `gcc_usb_phy_cfg_ahb2phy_clk` [3204] | PHY register bus; hardware-gated |
| `0x12000` | `GCC_QUSB2PHY_PRIM_BCR` [3881] | PHY reset, bit 0 |

Wrapper, base `0x0a6f8800` ([L] `dwc3-qcom.c:28-38`): `0x08` general config (bits 0, 3, 8),
`0x10` HS PHY control (bits 20, 28), `0x30` SS PHY control (bit 24). Core, base `0x0a600000`:
the offsets in `dross/user/dwc3d/src/regs.rs`, compared with Linux in `register-check.txt`.

### 11.2 QUSB2 tuning (offsets from PHY base; [L] `phy-qcom-qusb2.c:237-270`)

| Register | Mainline and base stock tree | OnePlus enchilada ([R] `enchilada.dtsi:568-592`) |
|---|---|---|
| `0x198` PLL bias control 2 | `0x20` | `0x19` |
| `0x220` impedance control 1 | `0x08` | `0x07` |
| `0x240` tune 1 | `0x45` | `0x46` |
| `0x244` tune 2 | `0x29` | `0x2b` |

All other entries agree: `0x04`=`0x03`, `0x18c`=`0x7c`, `0x2c`=`0x80`, `0x184`=`0x0a`,
`0xb4`=`0x19`, `0x194`=`0x40`, `0x214`=`0x21`, `0x224`=`0x58`, `0x248`=`0xca`, `0x24c`=`0x04`,
`0x250`=`0x03`, `0x23c`=`0x00`; power-down `0x210` is written `0x23` first and `0x22` last; PLL
ready is bit 0 of `0x1a0`. OnePlus also sets `qcom,overwrite-bias2-disable`, which stops the
stock driver from replacing bias control 2 ([R] `phy-msm-qusb-v2.c:714-719`).

### 11.3 Identity presented to the host (`dross/user/dwc3d/src/descriptors.rs`)

Vendor `0x1209`, product `0x0001`; device class 2; one configuration, 500 mA; interface 0 class
2/6 with an interrupt endpoint `0x82`; interface 1 class 10, alternate 1 with bulk `0x81` and
`0x01`, 512-byte packets; device address `02:64:72:6f:73:73`, host address `06:64:72:6f:73:73`.

## 12. Sources

- Linux v6.12 (`adc218676eef25575469234709c2d87185ca223a`),
  `https://github.com/torvalds/linux/blob/v6.12/` + `drivers/clk/qcom/gcc-sdm845.c`,
  `drivers/phy/qualcomm/phy-qcom-qusb2.c`, `drivers/usb/dwc3/dwc3-qcom.c`,
  `drivers/usb/dwc3/core.c`, `drivers/usb/dwc3/core.h`, `drivers/interconnect/qcom/sdm845.c`,
  `drivers/iommu/arm/arm-smmu/arm-smmu.h`, `arch/arm64/boot/dts/qcom/sdm845.dtsi`.
- OnePlus kernel, `https://github.com/OnePlusOSS/android_kernel_oneplus_sdm845` at
  `1f584f0fefc7a67853f95b00880847a0d4302d1c`: `arch/arm64/boot/dts/qcom/enchilada.dtsi`,
  `enchilada-pvt-v2.1-overlay.dts`, `drivers/usb/phy/phy-msm-qusb-v2.c`,
  `drivers/usb/dwc3/dwc3-msm.c`.
- Reports on macOS and ECM notifications: `https://developer.apple.com/forums/thread/769793`
  (unanswered question) and the Zephyr discussion it cites,
  `https://github.com/zephyrproject-rtos/zephyr/discussions/69211` (seen in search results only).
- In tree: `dross/user/dwc3d/` (README, `src/`, `tests/`), `dross/user/usb-nettest/`,
  `dross/user/qcom-platform/README.md`, `BROKER.md`, `src/ufs.rs`, `src/geni.rs`,
  `dross/kernel/src/platform/aarch64/qcom.rs`, `qcom_power.rs`, `smmu.rs`, `smmu_wlan.rs`,
  `smmu_inventory.rs`, `qcom_watchdog_runtime.rs`, `dross/abi/src/lib.rs`,
  `dross/user/ufsd/src/native.rs` (the model for lease, grants and DMA), `dross/user/rt/src/pci.rs`,
  `dross/unix/` (`build.py`, `stage-hw.py`, `test.py`, `ethernet/PROTOCOL.md`),
  `dross/netstack3/netd/README.md`, `dross/aarch64/test-virtio.py`,
  `dross/aarch64/apple/desktop.py`, `dross/phone/` (`ENCHILADA.md`, `README.md`, `WATCHDOG.md`,
  `record_boot.py`, `run.py`, `build_enchilada.py`).
- Evidence: `results/oneplus-6t/usb/`; `results/oneplus-6t/firmware/abl-findings.md`;
  `results/oneplus-6t/reports/OnePlus 6T dross port proposal.md` (decision 2, Phase 5);
  `results/oneplus-6/port-20261111/smmu-inventory-1/`, `wifi/rfsa-inputs/*.dtb`;
  `results/oneplus-6/boot-20261111/` (`battery-before.log`, `getprop.log`,
  `stock-kernel-config.log`, `abl-comparison.json`); `results/oneplus-6/gps-20261112/kernel-half.md`.
