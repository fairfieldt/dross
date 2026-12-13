# Hardware references

Register names, offsets and fields, and the order the chip is programmed in, follow X.org's
`xf86-video-ati` 6.14.6, the last release with the legacy (pre-KMS) mode setting for the RV100
([xf86-video-ati-6.14.6.tar.bz2](https://xorg.freedesktop.org/releases/individual/driver/xf86-video-ati-6.14.6.tar.bz2),
SHA-256 `aa5286b3e4f0187d7df14785c06dd800255d9405205dbf061da5d77df86bec36`; MIT, `COPYING` SHA-256
`58847c8e97190c401afa84b3f0b8b147379c876a184e99af2cb51bfd40ac8936`). Files in it, by SHA-256:

- `src/radeon_reg.h` (`d5d2c15da18fcfbcc1a7878015b9fc2a23982b4207dce0fbcf10da464db33778`): every register
  offset and field in `lib.rs`'s `reg`, and the PLL's indexes.
- `src/radeon_bios.c` (`7ac630758c5f97b28557f77c067f4cb57b28e9d39009864ae738eac5edd199ff`): the legacy BIOS's
  header pointer at 0x48 and the AtomBIOS signatures (`RADEONGetBIOSInfo`); the PLL block at header + 0x30, its
  revision, reference clock, reference divider, VCO and input limits (`RADEONGetClockInfoFromBIOS`); the flat-panel
  table at header + 0x40, its size, dividers and timing entries (`RADEONGetLVDSInfoFromBIOS`). `bios.rs`.
- `src/radeon_driver.c` (`89d7f53c6bbb331bf33d7468f350ce732c2a3ab5fd4f49adbad35fe7923910a2`): the PLL limits
  for a BIOS without them (`RADEONGetClockInfo`); the RV100's 5 ms after each PLL data access
  (`CHIP_ERRATA_PLL_DELAY`, `RADEONPllErrataAfterData`); 8 MB of video memory when `CONFIG_MEMSIZE` reads 0.
- `src/legacy_crtc.c` (`3d802e79fe36c9a22718492dfab2debcd55d40ffd9174d316110f7c6754c4104`): the CRTC's register
  values for a mode (`RADEONInitCrtcRegisters`) and their order (`RADEONRestoreCrtcRegisters`), the CRTC's DPMS
  on (`legacy_crtc_dpms`), the PLL's programming sequence and gain (`RADEONRestorePLLRegisters`, `RADEONComputePLLGain`), the post
  divider codes, and the BIOS's panel dividers taken as register fields.
- `src/legacy_output.c` (`2f59ffb452b0770c893f2b87d3a5e453a763afb12e46577ccdc9674ba5aea5b1`): the scaler's
  registers at the panel's own size (`RADEONInitRMXRegisters`, `RADEONRestoreRMXRegisters`, `RADEONGetPanelInfoFromReg`);
  that an LVDS panel's mode set leaves `FP_GEN_CNTL` alone; `DAC_CNTL`'s 8-bit value.
- `src/radeon_crtc.c` (`be79bf8fb9bdc39f01206dd6a20c8e42ccf12da57ca72e297f8bb59291f8fc92`): the PLL search
  (`RADEONComputePLL_old`) whose choice for a panel `pll.rs` reproduces (a fixed reference divider, even post
  dividers up to 12, the first closest), and the palette load (`radeon_crtc_load_lut`).
- `src/radeon_macros.h` (`3b47e2b2e512b1a1231ad5056a083936dff3f1d51110e2578a6221b5b7a224f3`): what
  `OUTREGP`, `OUTPAL` and `PAL_SELECT` write.
- `src/radeon_cursor.c` (`60e372dd84fda4b7257799c648987399503574f5c2fabed4a3f4a082a4975941`): the hardware cursor
  (`Cursor` in `main.rs`, `cursor` in `lib.rs`): a 64x64 image, always 32 bits a pixel, 256 bytes a line, on a 256-byte
  boundary in video memory (`RADEONCursorInit`); on the first CRTC, CUR_HORZ_VERT_OFF and CUR_HORZ_VERT_POSN written
  with CUR_LOCK and then CUR_OFFSET, the image's origin moved in off the left and top edges with CUR_OFFSET that many
  lines further on (`radeon_crtc_set_cursor_position`); CRTC_GEN_CNTL's CRTC_CUR_EN with mode `2 << 20` (ARGB) set, and
  cleared to hide it, through MM_INDEX and MM_DATA (`radeon_crtc_show_cursor`, `radeon_crtc_hide_cursor`).
- `src/radeon_exa_funcs.c` (`e70bfd453ea0e440cf5a63dc49236e23ddeb6cf9697bec7ff27034122c9b9ed0`): the 2D
  engine's ops (`engine.rs`, `Engine` in `main.rs`): a solid fill as DP_GUI_MASTER_CNTL with the destination's pitch
  and offset, a solid brush, the destination's data type, a colour source and ROP3_P, the colour in
  DP_BRUSH_FRGD_CLR, then DST_Y_X and DST_HEIGHT_WIDTH (`RADEONPrepareSolid`, `RADEONSolid`); a copy with both
  pitches and offsets, no brush, ROP3_S and the source in memory, DP_CNTL's directions, and for a copy that runs
  right to left or bottom to top the last column or line as the start (`RADEONDoPrepareCopy`, `RADEONCopy`); the
  destination cache flushed after a run (`RADEONFlush2D`).
- `src/radeon_accel.c` (`9d9df80ef75e10695efa4c263327ae9ef69fb65cdfce5c74219a971ee98e71b0`): the engine's
  defaults (`RADEONEngineRestore`: DEFAULT_SC_BOTTOM_RIGHT, the brush's and source's colours, the write mask,
  DP_DATATYPE's byte order), RB3D_CNTL cleared on a chip before the R300 (`RADEONEngineInit`), its reset
  (`RADEONEngineReset`: RBBM_SOFT_RESET pulsed twice), the 3D destination cache's flush (`RADEONEngineFlush`), and
  the FIFO's free entries in RBBM_STATUS (`RADEONWaitForFifoFunction`); `radeonGetPixmapOffset` adds the memory
  controller's `fbLocation` to an offset in video memory.
- `src/radeon_commonfuncs.c` (`04276b76e298f23271f4bcfa58dd64b318cb7305e195634d3ea94dda4e238518`): the idle wait
  without the command processor (`RADEONWaitForIdleMMIO`: all 64 FIFO entries free, RBBM_ACTIVE clear, then the
  flush).

Linux's radeon DRM (GPL), read for the same behaviour on the same chips and nothing copied, at
[v6.12](https://github.com/torvalds/linux/tree/v6.12/drivers/gpu/drm/radeon): `radeon_cursor.c`
(`28ccde298f2d5b72cbd6fd698cc82caa8139f21229c78c057acd5691927449ff`) shows and hides the legacy cursor the same way
(`radeon_show_cursor`, `radeon_hide_cursor`, RADEON_CRTC_CUR_MODE_24BPP) and takes the origin off an edge as the
distance off it, where xf86-video-ati adds one (`radeon_cursor_move_locked`); radeond takes Linux's. `r100.c`
(`4c7102c89aa4c8c0001d9c839a7674e77a879c439d1f4dbefd2838725055a893`) gives a pitch-and-offset word as `(pitch << 22)
| (offset >> 10)` with the pitch in 64 bytes (`r100_copy_blit`), puts video memory at the PCI aperture's address in
the memory controller's space (`r100_mc_init`, `S_000148_MC_FB_START`), and invalidates the host path's read buffer
through HOST_PATH_CNTL before the CPU reads what the GPU wrote (`r100_ring_hdp_flush`); `radeon_reg.h`
(`ed549525a1668899fd0c348ac6d1f52f3d9f4abc08d10387c8666cceaa5c552d`) has the same registers and fields.

Linux's `radeonfb` (GPL) was read for its behaviour on a panel while deciding what to leave as the BIOS set it;
nothing here comes from it.

The PCI data structure a ROM's pointer at 0x18 leads to (`PCIR`, the vendor at +4 and the device at +6) is the
PCI Firmware Specification's (3.0, section 5.1). CVT reduced blanking (`Mode::reduced_blanking`) is VESA's
Coordinated Video Timings Standard 1.2: blanking 160 pixels, sync 32 after 48, at least 460 us of vertical
blanking, front porch 3 lines, back porch at least 6, the sync's width by aspect ratio, the clock in 0.25 MHz steps;
the unit test compares two of VESA's published timings.

The VAIO's own numbers are `dross/vaio/HARDWARE.md`'s, quirk 3: the PLL block XFree86 logged on a PCG-C1
(reference 27 MHz, divider 60, VCO 120-350 MHz), 0 MB reported for 8 MB fitted, and both syncs active high.

What QEMU's `ati-vga` honours, which decides what `test-qemu.py` can prove, is from QEMU 10.0.13's
`hw/display/ati.c` (`a9f49f4a7e1c1b0e39d076297ae50acf32b22067416daff3098ef34e9c016a83`), `ati_regs.h`
(`a24f9d92dfc83ee019a155624c1899ce9b80d0d8f235648b51635a7eb115394e`) and `ati_int.h`
(`717d2369966b5a4cba7410ff8fa164a0c6db0a111947bfba602f8a2ad732017f`), the same in 10.0.0
([source](https://gitlab.com/qemu-project/qemu/-/tree/v10.0.13/hw/display); GPL, read only): the mode switches
when `CRTC_GEN_CNTL`'s enables change or `CRTC_EXT_CNTL`'s display disable clears, and takes the display sizes,
pixel format, pitch and offset; the PLL, the sync and blanking timing, the panel registers and the palette in 32-bit
modes do nothing, and the PLL and panel registers read as 0. Its hardware cursor is only the 2-bit AND/XOR one
(`ati_cursor_define`, `ati_cursor_draw_line`), with the origin taken only as a shift of the offset, and with
`guest_hwcursor=true` it redraws 63 of the 64 lines a moved cursor leaves (`ati_cursor_invalidate`).

Its 2D engine (`ati_2d.c`, `bc810de24150da5bb4f64a9940b262c09f134e1dde68a83599b75376b062db04`) does a blit when
DST_HEIGHT_WIDTH is written, and only ROP3_S, ROP3_P (the brush's foreground colour as a solid fill) and the two
constant ROPs, with the pitches and offsets of DST_PITCH_OFFSET and SRC_PITCH_OFFSET when DP_GUI_MASTER_CNTL's
destination bit is set, and directions from DP_CNTL; RBBM_STATUS always reads 64 free entries and idle, and
MC_FB_LOCATION reads 0. It marks memory changed for its display from the display's start plus the destination's
offset, and only when the destination's start passes its check against the display's start: for radeond's surface at
the end of video memory the marking misses, and the display keeps the old picture. Measured: test-qemu.py at the
engine's first commit with radeond's rewrite turned off found 84192 pixels of the old pattern where the engine had
drawn (results/vaio-radeon-accel-20261212/qemu/engine-notouch.out), and with it, none. So radeond rewrites a byte of
each page the engine wrote on the surface, on QEMU only, which it knows by the PCI subsystem vendor 1af4 that QEMU
gives devices that set none.

### Retained-controller S3

`sleep.rs` compares the memory/aperture/panel and clock state before and after sleep, not just the CRTC mode.
The register offsets are from Linux v6.12's `radeon_reg.h` (above) and
[`include/video/radeon.h`](https://github.com/torvalds/linux/blob/v6.12/include/video/radeon.h)
(`MEM_REFRESH_CNTL`, `pllMDLL_CKO`, `pllMDLL_RDCKA/B`). `MC_STATUS`'s low two bits report SDRAM
power-up complete for the two channels. Linux's
[`radeon_pm.c`](https://github.com/torvalds/linux/blob/v6.12/drivers/video/fbdev/aty/radeon_pm.c)
also checks these bits for M6 SDRAM initialization; no initialization sequence is copied here.

PARK requires a live window lease, a verified mode, no chip IRQs and an idle engine. The window owner
must park first, including its seat thread. After the engine caches drain, the driver's portion of
VRAM (heap, cursor images, scanout) is shadowed in system RAM, PCI bus mastering disabled and read
back, and the cursor and CRTC fetches stopped. No allocation, lease or image is passed to a new owner.
CANCEL restores the two changed CRTC registers; the chip never needs BME. WAKE requires pcid to have
restored normal access with unchanged BARs and BME off. Only a retained, powered-up controller and panel
are supported: a mismatch is an uncertain WAKE, **not** permission to re-POST or guess SDRAM timings.
Before returning to the parked desktop we test an actual engine fill if present, restore and compare every
shadow word, reapply the saved display mode and cursor, and verify dividers and changing scan lines
on the M6. The QEMU RV100 lacks the memory power, PLL and scan-line registers and proves none of them on
hardware. A machine that loses the memory clock, SDRAM setup or LVDS power needs a separately validated
Sony-specific cold reinitialization/firmware path; see `vaio/HARDWARE.md`, quirk 8. Real S3 is unverified.
