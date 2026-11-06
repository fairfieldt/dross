# Van Gogh display resume prerequisites

Display does not return after real S3, and restoring it is the main remaining S3
work. Native S3 ends with `DCN scanout: no active DCN surface`. Firmware does not
restore the panel: stock SteamOS without amdgpu, with the firmware framebuffer in use,
wakes with a dark panel that stays dark after repainting
(`results/deck-20261105-power/gop-*.jpg`). The current-mode adapter can use a preserved
firmware surface; it cannot reconstruct a lost timing generator, link or panel mode.

The source baseline is Linux 7.3-rc7, commit `24a19b953e2a`. Paths below are
relative to `drivers/gpu/drm/amd/`. The division between the display manager,
Display Core and hardware blocks is described in the
[Linux Display Core documentation](https://docs.kernel.org/gpu/amdgpu/display/index.html).

| Source | Relevant operation |
|---|---|
| `display/amdgpu_dm/amdgpu_dm.c` | `dm_suspend`, `dm_resume`: cached state, DMUB before DC, connector detection, state restore and watermarks |
| `display/amdgpu_dm/amdgpu_dm_dmub.c` | `dm_dmub_hw_resume`, `dm_dmub_hw_init`: preserved firmware check or full firmware/windows/mailbox initialization |
| `display/dmub/src/dmub_srv.c` | DCN301 selects DCN20 control/diagnostics with DCN30 firmware/window setup; `dmub_srv_wait_for_auto_load` |
| `display/dmub/src/dmub_dcn20.c` | DMUB control, boot flags, windows, mailboxes and fault readback |
| `display/dc/hwss/dcn301/dcn301_init.c` | DCN301 hardware function table, including `dcn10_init_hw` and eDP power/backlight helpers |
| `display/dc/hwss/dcn10/dcn10_hwseq.c` | Clocks, DCCG, BIOS golden initialization, encoder initialization and display-pipe setup |
| `display/dc/link/link_dpms.c` | eDP panel power/HPD, AUX receiver power and link training before video enable |
| `display/dc/dcn301/dcn301_panel_cntl.c` | Panel-power, backlight and PWM readback/initialization |
| `amdgpu/amdgpu_device.c`, `amdgpu/amdgpu_atombios.c` | ASIC POST decision from BIOS scratch7, independently of display resume |

## Firmware preservation and POST

Linux's DMUB resume checks `DMCUB_CNTL.DMCUB_ENABLE`. An enabled controller
takes the preserved-firmware path and waits up to 100 ms for
`DMCUB_SCRATCH0.DAL_FW` and `MAILBOX_READY`. Otherwise Linux performs full
DMUB initialization. That path needs `amdgpu/vangogh_dmcub.bin`, firmware and
VBIOS buffers, stack/BSS, code/data windows and mailbox state. With PSP loading,
the signed instruction payload is also registered as `AMDGPU_UCODE_ID_DMCUB`.
gpud now loads and starts DMCUB through PSP (`driver/shim/core/dmub.c`), after the
other IP blocks and before any display change. It stops before PSP and GMC on a
transition, and starts again after them. On the LCD Deck it reports load status 0 and
boot status `0x3` (firmware running, mailbox ready) at cold boot and after real S3, with
firmware scanout unchanged and cold GPU performance (`results/deck-20261105-power/dmub-a/`).
Nothing sends it display commands yet. Without `vangogh_dmcub.bin`, gpud keeps the firmware
display and logs that DMUB did not load.

Those flags establish Linux's firmware readiness condition; they do not grant
ownership of a firmware-created mailbox or prove that an eDP receiver has a
trained link. A GOP baseline may have different firmware flags. Preserve that
baseline as evidence instead of rejecting an already working GOP merely
because a DAL-specific flag is absent.

For this GPU generation, Linux's separate ASIC POST decision checks bit 9
(`ASIC_INIT_COMPLETE`) in BIOS scratch7. A set bit suppresses ASIC POST; it
does not attest to a running display mode. The scratch base comes from ATOM
firmware information and must not be guessed from an older ASIC.

Offline inspection of the captured Deck VBIOS (`113-AMDAerithJ-005`, SHA-256
`3bcff1f2ec46efbb148a23cc8a6959c8c5198a8c639b28914c3af26614c932cc`)
finds a 41-byte ASIC_Init table at `0xa732`, calling EnableDispPowerGating at
`0xac46` and setting the ASIC-init completion bit. This is not a GOP protocol
entry point or proof that a lost LCD mode is restored. Platform firmware may
preserve/reconstruct display state during S3 wake; that remains a hardware
question. No firmware was executed for this inspection. Source hashes and
table bytes are archived in `results/deck-20261104/dcn-s3-source-map.json`.

## Captured Linux panel and firmware reference

`results/deck-20261104/display-linux-oracle/display-oracle.json` records a
connected, enabled `eDP-1` sink with EDID name `ANX7530 U`. Its preferred
timing is 800×1280 at 69.27 MHz, with 872×1324 totals (about 60 Hz). Linux's
current, verified and reported link settings all show two lanes at rate
`0x06` (RBR, 1.62 Gbit/s per lane), with spread `0x10` (0.5% downspread at
30 kHz). The DTN dump has active OTG0 and training complete on link encoder0.
These observations identify a working Linux mode; they do not establish the
GOP baseline or replace sink-side capability/training reads on resume.

The captured VBIOS display-object table v1.4 at `0x2528` has two paths. LCD1
is eDP connector `0x3114` through internal UNIPHY encoder `0x211e`, using
DDC record `0x90`: hardware AUX instance 0 / DDC1. Its HPD record names GPIO
UID 1, whose LUT entry is dword `0x5db5`, bit 0; the record's plugin-state
byte is 0. The GPIO address agrees with DCN301 `DC_GPIO_HPD_A`, and DDC1 is
dword `0x5d91`. The external DP path uses UNIPHY1, AUX instance 2 / DDC3 and
HPD UID 3. These are decoded board routes, not a live HPD or receiver-status
measurement; source hashes and raw records accompany the private source map.

The private `vangogh_dmcub.bin` in that directory is 85,620 bytes, SHA-256
`a9fd60b41b5924f8826a7d604c667716ef38c9af156ef42ad2651807b4fb2654`.
Its header is version 1.0, IP 3.0, firmware `0x0300000a`, with an 85,364-byte
instruction region and no BSS payload.

## Read-only before/after snapshot

`Device::display_snapshot` captures DCN301 state without register writes,
indirect register selectors, AUX transactions or firmware messages. The
existing root-controlled `SIGUSR1` dump calls it while holding the request
gate. It checks PCI identity, memory decoding and PMCSR D0 (when that
capability is present), and records BAR5 before reading MMIO. A future
platform coordinator can call it under the same gate before GPU suspend and
after PCI D0/BAR decoding and the original BAR mapping are restored on wake.
Capture the baseline after acknowledged firmware scanout restore; an active compositor
can change surface addresses during a capture.

The whitelist is verified against the imported, unchanged DCN301 offset
header. Raw all-ones reads remain visible and decode as unknown. OTG frame
counters and the DMUB timer are read twice, 40 ms apart; the actual capture
interval is logged. This records progress without issuing a DMUB heartbeat
command. No result changes power policy or attempts repair.

| Snapshot group | Evidence and limit |
|---|---|
| ATOM scratch6/7 | Firmware-reported base, accelerated-mode raw bits and ASIC-init completion; no display/link guarantee |
| DMUB control/boot | Support, enable/reset and DAL/mailbox flags; compare with the working GOP baseline |
| DMUB windows/mailboxes/faults | Code/mailbox/state mappings, queue pointers, raw scratch state and fault addresses; readback conveys no mailbox ownership |
| Four OTGs | Enable, totals/blanking, position, clock control and 24-bit frame-counter progress; a running OTG alone does not prove visible pixels |
| Four HUBPs | Geometry, pitch, format, tiling/compression, VMID, programmed/in-use address and pending flip flags |
| Four DIG/DP paths | Encoder enable, route/mode, training-complete source bit, video enable/status, M/N timing and PHY flags; receiver status still needs AUX/physical proof |
| Two panel controllers | Sequencer target/control, digital-power override, backlight and PWM state; retain raw values for transitions |

A preservation candidate has the expected firmware HUBP mode/address in use,
running OTG counters, matching routing/timing, enabled video output and the
same panel-power state as its baseline. The DMUB state should be interpreted
against that baseline. Final proof still requires a bounded fresh flip and
visible LCD output; source-side training flags can remain stale after loss of
receiver power.

Boot 61 accepted the read-only snapshot on the native Deck before and after
the retained GPU cycle. At 34.075 s and 70.785 s, PCI was D0 with BAR5 `0x80300000`,
ATOM scratch7 was `0x0070020a`, and the same linear 800×1280/pitch 832 firmware
surface remained in use at `0xf400000000`. OTG0 advanced three and two frames
respectively during the 40 ms sample. Link0 retained training-complete and
active video flags with unchanged timing. The GOP's DMUB control was
`0x00020000` in both samples: supported, disabled and held in soft reset,
with zero boot flags/mailboxes. Thus this working GOP does not require a
running DAL firmware instance. No DMUB firmware or mailbox was adopted.
Evidence is `results/deck-20261104/boot61/after-cycle-log.txt`; exact rendering
and the retained-client cycle passed in the same run. These observations do
not establish S3 preservation or sink readiness following power loss.

## If display state is lost

The plan is Linux's Display Core, unchanged under `driver/linux`, behind a small native
layer. The Deck VBIOS has only 8 of its 81 command tables; the encoder, transmitter
and pixel-clock tables are empty, so a restore needs DMUB and can't be register replay.
A restore needs explicit state and upstream sequencing for:

1. Platform PCI decoding, retained memory/GMC addressability, display clocks,
   DCCG and matching SMU watermarks.
2. DMUB firmware and its owned regions/mailboxes when firmware did not survive.
3. The actual eDP encoder/AUX/HPD mapping and panel identity, link rate, lane
   count, timing and panel-specific delays from VBIOS/EDID/DPCD.
4. Panel power and HPD readiness, receiver power, PHY settings and bounded
   AUX clock-recovery/channel-equalization training.
5. OTG/MPC/OPP/HUBP programming, stream enable and backlight sequencing, with
   completion and pixel proof before retiring any old surface backing.

## Display Core in gpud

Display Core for DCN 3.0.1 is compiled into gpud, unchanged under `driver/linux` (see `PROVENANCE.md`), and off by
default. `driver/shim/core/dc_dm.c` is the native display manager, `dc_dm_services.c` is what Display Core calls back,
and `dc_other_asics.c` stubs the code for other ASICs. A stub reports its name and ends the attempt.

`gpud serve --display-core probe` creates Display Core, runs `dc_hardware_init`, detects the eDP link, reads DPCD and
EDID, compares them with the panel facts above and validates the boot timing. `--display-core takeover` also commits a
stream and a plane for the GOP surface, without training the link. `--display-core-backlight N` then holds the backlight
at N percent for 3 s through Display Core and restores it. `dross/deck/build-desktop.py` takes the same options.

Any failure logs its stage and keeps the firmware surface path. Display Core runs on its own thread, and gpud stops
waiting for it after 10 s. It is never torn down, so a failed attempt leaves it allocated and idle. Once Display Core has
programmed the plane, `dcn.rs` also accepts its pitch field: it writes pitch minus one (831), where firmware leaves 832.

The probe passes on the LCD Deck in about 75 ms: 2 lanes RBR, EDID match, boot timing validation pass and stream
validation OK. Takeover has not run on hardware yet.

`dc_setup_system_context` must not run the rIOMMU prefetch here, so `dc_dm.c` sets `skip_riommu_prefetch_wa`. With the
prefetch (`dcn21_dchvm_init`), `RIOMMU_CTRL0` goes from 0 to 0x2 and `RIOMMU_STAT0` from 0x1 to 0x3. The first symptom is
12 IOMMU page faults from `04:00.0` at 1 GiB-aligned IOVAs in the GPU's domain, which differ from boot to boot. The next
IOMMU command then fails: AMD event 6 (`COMMAND_HARDWARE_ERROR`), flags 0x500, which decodes as a target abort on the
command buffer read. The kernel panics, on the first command after the prefetch
(`results/deck-20261105-power/dc-c`). Without the prefetch there are no faults, the machine stayed up over 5 minutes, and
`oscar-dpmcheck` rendered 8687 exact frames with a longest frame of 13943 us (`results/deck-20261105-power/dc-d`).

This avoids the fault and does not explain it. Linux 7.3-rc7 never sets this flag, so upstream runs the same init, and
stock SteamOS 3.9.5 with AMD-Vi on showed no AMD-Vi errors in about a minute. Its kernel has not been read, so whether
it runs this init there is not established. The IVHD flags (0xb0) rule out `HT_TUN`, `PASSPW`, `RESPASSPW` and `ISOC` as
the difference: all four are off under both. Linux's translated domain, ATS and its invalidation timeout are untested.
The cost is no scanout from IOMMU-mapped GTT, because DML then sees `hostvm` off. gpud's scanout surfaces are in VRAM.

Limits: Display Core has no suspend or resume path yet, so it stays idle after a power transition and the panel is still
dark after real S3. A takeover sets the ATOM accelerated-mode
bit, which `dcn10_init_hw` reads as a reason to tear the mode down, so a later gpud in the same boot refuses to start
Display Core. External DisplayPort is not handled.

The captured Linux oracle retains cached EDID, connector/link settings, the
DM display-state dump and the private `vangogh_dmcub.bin` firmware. The
snapshot deliberately cannot replace sink-side AUX reads. A saved register
array is insufficient for these power/link dependencies; blind replay is not
implemented. Linux's `dm_resume` reconstructs and restores its cached display
state even when ASIC POST was unnecessary.
