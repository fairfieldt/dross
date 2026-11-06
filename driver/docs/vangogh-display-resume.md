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

`gpud serve --display-core` creates Display Core, runs `dc_hardware_init`, detects the eDP link, reads DPCD and EDID,
compares them with the panel facts above and validates the boot timing. It then commits a stream and a plane for the GOP
surface without training the link. `dross/deck/build-desktop.py` takes the same option.

Display Core runs on one owner thread, and gpud stops waiting for a call after a set time. A call that does not return may
still be using the hardware, so Display Core is not called again after that, and gpud keeps serving the GPU. Until the
stream is removed, any failure logs its stage and keeps the firmware surface path. Display Core is never torn down, so a
failed attempt leaves it allocated and idle. Once Display Core has programmed the plane, `dcn.rs` also accepts its pitch
field: it writes pitch minus one (831), where firmware leaves 832.

The takeover passes on the LCD Deck in 149 ms with no IOMMU faults, and the desktop comes up on Display Core's pitch of
831 with a straight picture and correct colours (`results/deck-20261105-power/dc-h`). The camera saw no black frame at
takeover, but it records at 5 fps, so a blip shorter than 200 ms could be missed.

### Backlight

The first takeover test did not change the backlight (`results/deck-20261105-power/dc-h`): the panel measured the same
before, during and after, while the log said `accepted 1`. `abm_feature_support` drops ABM commands unless
`link->panel_type` is LCD, and only the display manager sets that field; Linux's `amdgpu_dm_set_panel_type` defaults to LCD.
`edp_set_backlight_level` returns true either way, so that log line proved nothing. With the type set, the PWM follows:
duty 100.0%, 9.9% and 29.9% in the registers, and the camera shows clear steps at each
(`results/deck-20261105-power/dc-i`).

`dc_link_get_backlight_level` reads `BL1_PWM_CURRENT_ABM_LEVEL`, not the PWM, and `dcn10_init_hw` never initializes it on
this ASIC because it looks only at `res_pool->abm` and DCN 3.0.1 has `multiple_abms`. So its value says nothing about the
panel; `dc_dm.c` logs the PWM registers instead. For the same reason `dc_dm.c` sets the level after each commit, as
`amdgpu_dm_commit_streams` does. The GOP leaves `BL_PWM0_CNTL` at `0xc0003b5b` with period `0x000c0c41`, a duty of 30.2%,
and there was no dim step at takeover in `dc-i`.

### Panel off and on

Linux's suspend removes the stream through `drm_atomic_helper_suspend` before `dc_set_power_state`, so `dc_dm.c` does the
same: a `dc_commit_streams` with no streams, then a new stream and plane. That is the first real link training here, with
panel power, the HPD wait, and DMUB's transmitter and pixel clock services. It reads DPCD lane status afterwards, because
Display Core's commit can succeed without a trained link. A failed panel-on is tried once more from panel-off.

This passed in S0 on the LCD Deck, in a test since removed (`results/deck-20261105-power/dc-i`). Panel off leaves sequencer `0x10001`, state `0x910` and
link active 0, and the camera shows black for about 3 s. Panel on takes 104 ms with 2 lanes RBR, lane status `0x77` and
alignment `0x1`, and the same picture returns. The backlight still works afterwards, and the desktop then comes up straight
with correct colours and no IOMMU faults. The takeover commit is seamless (`seamless 1`) and the panel-on commit is not
(`seamless 0`), as intended. The camera records at 5 fps with auto exposure, so a blip under 200 ms could be missed, and
only step changes in brightness can be read from it, not absolute levels.

### Sleep

`gpud_vangogh_suspend` and `gpud_vangogh_resume` call Display Core under the request gate, on one owner thread that stays
alive from the first start, with DML's big stack. Each call is bounded: 2 s to suspend, 4 s to wake, and 3 s for one retry
of the panel, which stays inside the 10 s `system-pmcheck` allows for GPU resume. After a call times out, Display Core is
not called again. None of this can fail the GPU's transition: if the panel stays dark, gpud logs it and keeps serving.

Suspend runs after the window server has released the display, so the plane is back on the firmware address Display Core
knows. It follows `dm_suspend`: remove the stream, then D3, before DMUB stops. Wake follows `dm_resume`, after DMUB starts:
D0 (which also restores the system context, still without the rIOMMU prefetch, and the PWM registers), `dc_resume`, detect,
ABM configuration again because DMUB restarted, then a new stream and plane on the firmware address, training, and the
level held before sleep. `dcn.rs` reads the pipe again at the next display acquire. Refusing to start when accelerated
mode is set applies only to the first start.

For the desktop to return, the window server needs its private `power` channel, which `oscar-session` now forwards.

One real S3 passes on the LCD Deck (`results/deck-20261105-power/dc-l`), after the same sequence without sleep in `dc-k`.
Both used a debug gpud with the wait below and register dumps. ENTER returned `READY|RESUMED`, panel-on took 104 ms with
lane status `0x77`, the PWM returned to 29.9%, and the wake took 173 ms. A Vulkan client kept across the sleep read back
exact pixels, the window server reached generation 2, and there were no IOMMU faults. The camera shows the desktop, black
for about 24 s, the firmware's picture for about 2 s, then the same desktop. `dc-l` read the SMU mailbox response as `0x1`
on wake, so the guard that would have set it never acted and is gone. Clocks after a Display Core wake are not measured yet.

GFX first refused to go idle (`dc-j-a2`, `dc-j-a3`): `GRBM_STATUS` stayed `0xa0003028` for all of `block_idle`'s 100 ms after
the MEC halt, with GUI_ACTIVE and CP_BUSY set. `dc-k` dumped the same stop: the same value appears right after the KIQ ring
test that follows the unmaps, with fences equal and the graphics and compute HQDs inactive, and it clears within 200 us if the
MEC is left running. So `amdgpu_gfx_disable_kcq` now polls for up to 50 ms before the halt and logs how long it took.
`dc-k` spent that time logging, so it bounds the time needed and does not measure it, and why the halted state sticks is
not known. Linux has neither the wait nor the check. `block_idle` stays, and still refuses if the wait times out.

`system-pmcheck` takes `%cycles=N`, from 1 to 100, for repeated sleeps in one boot, 45 s apart. A failure in any cycle stops
with its usual line and every capability retained. When it exits, its power channels close, which each participant takes as
staying as it is (`windowd power: private channel detached: PeerClosed`). No later sleep can happen in that boot, so a real
trigger needs an owner that holds these channels for the whole session.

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

Repeated real S3, with the session running: `results/deck-20261105-power/dc-m` passed 3 of 3 in one boot on the older
kernel and `dc-q` passed 3 of 3 on the unixd kernel, each with the panel on in 104 ms at lane status 0x77, the same
backlight duty, exact Vulkan pixels and no IOMMU faults. Six cycles bound the failure rate only loosely: below about
40% at 95% confidence. Input after wake has not been checked.

Throughput across S3 on the older kernel, same boot, `oscar-dpmcheck` frames (`dc-p`): 8845, 8830 and 8810 cold; 8812 at
30 s after wake; 8782 and 8439 at about 6 min. The 8439 is unexplained. An idle `oscar-gpucyclecheck` lowers the figures
by about 10% whether or not the machine has slept (`dc-m`, `dc-o`), so it must not run during a comparison.

On the unixd kernel the same check gives 1018 to 1321 frames with no S3 and no Display Core (`main-cold`), and S3 was
not compared there: `dc-q` gave 1263 to 1488 after wake, with the idle client gone by then.

Limits: a takeover sets the ATOM accelerated-mode bit, which `dcn10_init_hw` reads as a reason to tear the mode down, so a later gpud in the same boot refuses to start
Display Core. External DisplayPort is not handled.

The captured Linux oracle retains cached EDID, connector/link settings, the
DM display-state dump and the private `vangogh_dmcub.bin` firmware. The
snapshot deliberately cannot replace sink-side AUX reads. A saved register
array is insufficient for these power/link dependencies; blind replay is not
implemented. Linux's `dm_resume` reconstructs and restores its cached display
state even when ASIC POST was unnecessary.
