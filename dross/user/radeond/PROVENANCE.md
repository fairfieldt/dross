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

Linux's radeon DRM (GPL), read for the same behaviour on the same chips and nothing copied, at
[v6.12](https://github.com/torvalds/linux/tree/v6.12/drivers/gpu/drm/radeon): `radeon_cursor.c`
(`28ccde298f2d5b72cbd6fd698cc82caa8139f21229c78c057acd5691927449ff`) shows and hides the legacy cursor the same way
(`radeon_show_cursor`, `radeon_hide_cursor`, RADEON_CRTC_CUR_MODE_24BPP) and takes the origin off an edge as the
distance off it, where xf86-video-ati adds one (`radeon_cursor_move_locked`); radeond takes Linux's.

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
