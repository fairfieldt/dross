# Deck input references and acceptance

The code is original MIT Rust; no Linux body is imported. All Linux references
are pinned to [5619b098e2fbf3a23bf13d91897056a1fe238c6d](https://github.com/torvalds/linux/tree/5619b098e2fbf3a23bf13d91897056a1fe238c6d).

- [`drivers/hid/i2c-hid/i2c-hid-core.c`](https://github.com/torvalds/linux/blob/5619b098e2fbf3a23bf13d91897056a1fe238c6d/drivers/hid/i2c-hid/i2c-hid-core.c):
  standard command-register/type/ID/opcode/data-register ordering;
  `i2c_hid_set_power` waits60ms before RESET, `start_hwreset` starts RESET and
  `finish_hwreset` waits1000ms for the zero-length input ACK, then powers on
  again. Input is a direct I2C receive on the asserted interrupt. This closed
  FTS owner requires the ACK and refuses startup if it times out.
- [`drivers/hid/hid-multitouch.c`](https://github.com/torvalds/linux/blob/5619b098e2fbf3a23bf13d91897056a1fe238c6d/drivers/hid/hid-multitouch.c):
  repeated X/Y usages distinguish position from tool-center; contact-count
  zero continues a multi-packet frame. Feature mapping reads ContactMax and
  the vendor Win8 blob. `mt_set_modes` only sets advertised mode features;
  this captured descriptor has no InputMode field, so none is invented.
- [`drivers/pinctrl/pinctrl-amd.c`](https://github.com/torvalds/linux/blob/5619b098e2fbf3a23bf13d91897056a1fe238c6d/drivers/pinctrl/pinctrl-amd.c)
  and [`pinctrl-amd.h`](https://github.com/torvalds/linux/blob/5619b098e2fbf3a23bf13d91897056a1fe238c6d/drivers/pinctrl/pinctrl-amd.h):
  per-pin DWORD and input-level bit16. Captured AML and SteamOS establish
  GPIO68 active-low at physical`fed81500+68*4=fed81610` for this LCD board.
  No GPIO mode, reset-pin or power-pin writes occur.
- [`drivers/hid/hid-steam.c`](https://github.com/torvalds/linux/blob/5619b098e2fbf3a23bf13d91897056a1fe238c6d/drivers/hid/hid-steam.c):
  exact Deck vendor-report button offsets, sticks and triggers. The vendor
  descriptor supplies opaque64-byte reports, not semantic button usages.

`results/deck-20261104/hardware-input-pm.json` supplies actual report descriptors:

```text
0c2967234e8f4e2061d8800108aab6da0a3125f9d3b67ea0a03aec1827624276 FTS3528,543 bytes
4725b6ce394a1fba02040ddab7efd6bced9b870fba7811a778f489243dcb9dbf Deck vendor,25 bytes
```

An independent test-only HID short-item walk generates report data from the
captured field offsets and limits. It proves report1 is472 bits plus ID
(60 bytes), four14-byte contact collections with position/tool X/Y pairs,
16-bit sizes, X0..800, Y0..1280, ContactCount0..16, and alternate reports6/7.
Tests exercise multi-packet count completion, unrelated IDs, malformed lengths,
closed feature2/5 framing and actual desktop-wire transition counting. Fourteen
host tests and native release builds pass after startup cleanup.

Physical acceptance is archived in boot80 and boot83. Boot83 tested diagnostic
ELF`837502308ab54c064db20db573341fbafcc6b6c42b722d7d188d1371815e0e3f`:
standard startup ACK/features succeeded; first real report1 was IRQ-low with
I2C length62 and correctly decoded/forwarded motion/down/up. It also recorded
all grips, D-pad, volume and power-button events. See
`results/deck-20261104/boot83/physical-input-proof.json` and
`native-input-gpu-proof-log.txt`; README lists acceptance and remaining limits.

Temporary unconditional diagnostic receives are removed from production.
The accepted raw IRQ capture justifies retaining the ordinary GPIO-gated path;
the cleaned ELF is explicitly a derived candidate, not the tested diagnostic
binary. No audio-volume or actual suspend behavior is claimed by input events.

Reviewed Linux file SHA256:

```text
668f42b4120f9a6c93885f5fce917e9f9c5d3fd058a8da856b13b8445ed4bfd1 drivers/hid/i2c-hid/i2c-hid-core.c
f2b663b28b05dd947475f60e8b4800d4135616844773486df5fb5b683585340e drivers/hid/hid-multitouch.c
f9f2d7403c044e8215afd31a81e9e2d09377bdb46ff1c4aa716d69fd71d668d7 drivers/hid/hid-steam.c
e805630e42fdf3aac9816397f4276e5fbcd9ff13a1facfa8ffa98eb6f7a337b7 drivers/pinctrl/pinctrl-amd.c
0c41dad9fc3c43efc67ee97a76cbb56fd268c96f5fad3d7793186d2ca6f6a7f8 drivers/pinctrl/pinctrl-amd.h
```

The optional private touch power gate follows `i2c_hid_core_suspend`: standard
SET_POWER(SLEEP) after the same-thread transfer boundary. Resume follows this
FTS device's unquirked `i2c_hid_core_resume` POWER_ON/60ms path and
`mt_reset_resume` contact release/advertised mode handling, not an invented
RESET_ON_RESUME quirk. It verifies retained I2C timing and descriptors and
refreshes the same closed read-only features; unexpected state quarantines.
Linux `i2c-designware-core.h` defines STATUS_ACTIVITY/TFE/RFNE, master/slave
activity and MASTER_HOLD_TX_FIFO_EMPTY; the gate requires those engines/FIFOs
idle with controller enable clear. `i2c-designware-common.c` supplies the
bounded bus-not-busy ordering. These two primary references are in the same
pinned Linux tree. CPU/native endpoint validation is documented in POWER.md;
native callback/lifecycle acceptance and the separate pending physical-input
and S3 checks are recorded there as well.

Boot86 accepted standard private touch Sleep and POWER_ON/60ms callbacks with
descriptor/feature/idle verification during firmware abort. The original
private endpoint then quarantined on healthy coordinator EOF, so no input
survival claim is made for that image. The derived EOF correction detaches
only a healthy Running owner with no pending reply, without device I/O.
Paused/Failed/uncertain replies retain quarantine. POWER.md records the exact
phase evidence and separates the pending post-cycle input/S3 checks.

Boot87 then accepted the corrected private lifecycle in frozen
`4b2be20fe1fca0b5573342ba8b02cab6214e8e046e1bc2042f054944ac428188`: Pause
status0/Paused40.214s, Resume status0/Running43.718s and healthy read-side EOF
detach43.9696s with no quarantine. Retained Vulkan, a second window check and
exact1MiB Ethernet passed afterward. Evidence is
`results/deck-20261104/boot87/native-pm-proof-log.txt`. The post-cycle physical
input request is pending here, and this abort test did not enter actual S3.

Boot92 accepted the same frozen `4b2be20f` owner after the complete USB HID
reset-and-verify path: Paused at 50.3926s, descriptors/features verified and
Running at 54.3006s, full graph success required by init at 54.5516s, then
healthy read-side EOF detach at 54.5541s. Evidence is
`results/deck-20261104/boot92/native-latest-log.txt` and
`native-pm-proof-log.txt`; exact post-abort 1 MiB Ethernet also passed.
No physical input request or actual S3 entry occurred. All code/fixtures match
the frozen `touch-power-4b2be20f/source.tar.gz`; only documentation changed.
