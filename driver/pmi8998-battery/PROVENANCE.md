# Source provenance

Every register, bit, scale and decoding rule comes from the drivers that run this PMIC, under GPL-2.0-only:

- **R11**: OnePlus kernel, commit `1f584f0fefc7a67853f95b00880847a0d4302d1c`
  (`https://github.com/OnePlusOSS/android_kernel_oneplus_sdm845/blob/1f584f0fefc7a67853f95b00880847a0d4302d1c/`).
- **L612**: Linux v6.12, commit `adc218676eef25575469234709c2d87185ca223a`
  (`https://github.com/torvalds/linux/blob/v6.12/`).

| File | SHA256 |
|---|---|
| R11 `drivers/power/supply/qcom/smb-reg.h` | `796a73597cfd29a5bf804668203f16b698f028606d2554c300c2176b696e5d77` |
| R11 `drivers/power/supply/qcom/smb-lib.c` | `1e3b6ca88aaeab4a82c3da223b60dc30896d969758bc9512770f80af0cee26a7` |
| R11 `drivers/power/supply/qcom/qpnp-smb2.c` | `9ba72017f2081a3e1a6122bf896c10336f68dc430f81a182863b5d4060b651d6` |
| R11 `drivers/power/supply/qcom/fg-reg.h` | `e1393142a7262d5403ec38cb085d6505cae29abbee19e1362d665edfd413da86` |
| R11 `drivers/power/supply/qcom/qpnp-fg-gen3.c` | `a3b53e4ba48636bf60fae5994431305d7f3947480e7182fd9d30e9ca92046589` |
| R11 `drivers/platform/msm/qpnp-revid.c` | `28402dbf8463dc247ed57edc8cb6ebe17d7db4aeb51c88bf0a7d4eedb9a5f015` |
| R11 `include/linux/qpnp/qpnp-revid.h` | `b2234cb1a04912e3e795edf42a68feb680f5959b2b3ade5974e89a4ec5ca9a34` |
| R11 `arch/arm64/boot/dts/qcom/pmi8998.dtsi` | `c42a5fff1bbdb49bf8ac43f38173b947c9268176cd3d87775f4596a06a0e3ff8` |
| L612 `drivers/power/supply/qcom_pmi8998_charger.c` | `292362c7409095078bd6d9701a552f78f982ac33a5fcb41260eecd5406273d55` |
| L612 `drivers/mfd/qcom-spmi-pmic.c` | `cba250364921bfff3e8cfe10372906631cf2cba70365b2d75eabb8822084b9bd` |
| L612 `include/soc/qcom/qcom-spmi-pmic.h` | `8a40cce8a28b78d4541253b99979243eef7f60d13245ae42832af1902f46a91d` |

`tools/check-sources.py DIR` (DIR holding `r11/` and `l612/` with those files) checks the hashes, evaluates the C
`#define`s and compares the constants in `src/regs.rs` and all 81 registers of `READ_NAMES` with them (310 comparisons, 0 mismatches). A changed constant or read address fails it.

## Where each part comes from

- **Bases.** PMI8998 is SPMI slave 2 (L612 `pmi8998.dtsi` `pmic@2`; stock overlay `qcom,pmi8998@2`). REVID at
  `0x100`, gauge BATT_SOC `0x4000`, BATT_INFO `0x4100`, memory interface `0x4400` (R11 `pmi8998.dtsi:24, 292, 316,
  331`, the same in the stock overlay entries 09 and 21). SMB2 charger peripherals `CHGR_BASE 0x1000` ..
  `MISC_BASE 0x1600` (R11 `smb-reg.h:18-24`; L612 `charger@1000`).
- **Identity.** REVID offsets REVISION1..SUBTYPE `0x0..0x5` (R11 `qpnp-revid.c:22-27`); type `0x51`
  (L612 `qcom-spmi-pmic.c:26`); PMI8998 subtype `0x15` (R11 `qpnp-revid.h:181`, L612 `qcom-spmi-pmic.h:32`). Gauge
  peripheral subtypes `0x10`/`0x11` at offset 5 (R11 `qpnp-fg-gen3.c:34-37, 5432`).
- **Byte order.** Voltage and current bytes are swapped on PMI8998 below REVISION4 2 (`PMI8998_V1_REV_WA`,
  R11 `qpnp-fg-gen3.c:5389`); temperature never is.
- **Percent.** `BATT_SOC_FG_MONOTONIC_SOC` and its copy must match (R11 `fg-reg.h:24-25`, `qpnp-fg-gen3.c:784-811`);
  0 and 255 are the ends, 1..254 scale to 1..99 rounding to nearest (`fg_get_msoc`, `:815-837`). `SOC_READY_BIT`,
  `MSOC_EMPTY_BIT` (`fg-reg.h:35-36`), `FG_ALGORITHM_EN_BIT` (`:39`).
- **Voltage, current, temperature.** `BATT_INFO_VBATT_LSB..IBATT_MSB` `0xA0..0xA3` (v2.0 and later),
  `BATT_TEMP_LSB/MSB` `0x50/0x51` (R11 `fg-reg.h:55-56, 87-90`). 122.070 uV a step; 488.281 uA a step, signed, bit 15;
  temperature 11 bits of quarter kelvin (`qpnp-fg-gen3.c:689-782`). The driver rounds to whole kelvin and uses 273;
  this crate keeps quarters, within 0.5 degree (host test). Current is positive out of the battery: time-to-full
  negates it while charging (`:3562`), time-to-empty uses it as is (`:3748-3751`).
- **Battery missing, JEITA status.** `BATT_INFO_SYS_BATT` bits 2:0, `BT_MISS_BIT`, `BATT_TEMP_STS` bits 7:4
  (R11 `fg-reg.h:105-131`).
- **Charger registers.** CHGR, USBIN and MISC registers and bits: R11 `smb-reg.h:33-232, 430-569, 643-646, 825-939`;
  the same names in L612 `qcom_pmi8998_charger.c:26-343`, relative to `0x1000`.
- **Scales.** Charge, pre-charge, input-limit and JEITA current-compensation registers step 25 mA (R11
  `qpnp-smb2.c:44-135` `step_u = 25000`; L612 `CURRENT_SCALE_FACTOR`, `:351`, and the pre-charge write at `:869-875`).
  Float voltage 3487.5 mV plus 7.5 mV a step (R11 `qpnp-smb2.c` `.fv`). `ICL_STATUS` is the limit in force
  (L612 `smb2_get_current_limit`, `:522-530`). Not decoded, raw only: `BATTERY_CHARGER_STATUS_3/4` (post-JEITA
  float voltage and current; neither driver supplies separate scaling for the status fields), `JEITA_FVCOMP_CFG`, the termination setting.
- **Charge path.** R11 `qpnp-smb2.c:2084-2097` selects software control, active high, by clearing CHGR_CFG2 bits 7:6.
  The command at `0x1042` alone does not report hardware enable. R11 `smb-reg.h:67-83` defines the post-JEITA
  current field (`0x100a`, reported raw) and the independent valid-input, disable, force-zero and enable status bits (`0x100b`).
- **Present, online, state.** Present is `USBIN INT_RT_STS` bit 4 (R11 `smb-lib.c:2763-2777`); online is
  `POWER_PATH_STATUS` use-USBIN and valid-source (R11 `:2779-2806`, L612 `:414-428`), DC the same with use-DCIN
  (R11 `:2712-2736`). Battery state as R11 `smblib_get_prop_batt_status` (`:1982-2080`), including the
  stage-enable and Qnovo test. L612 `smb2_get_prop_status` (`:474-520`) also reports not-charging on battery
  over-voltage; R11 does not, and this crate follows R11.
- **Source type.** APSD done bit, then an exact match of the masked result against the R11 table, and a QC charger is
  HVDCP2 unless HVDCP3 (R11 `smb-lib.c:294-375`). L612 tests bits instead (`:434-472`); for single-bit results the
  two agree.
- **Type-C advertisement.** An exact compare of `TYPE_C_STATUS_1` with the three Rp bits (R11 `smb-lib.c:2947-2961`).
- **Input-limit mode.** `USBIN_MODE_CHG_BIT` selects the limit register; without it the USB 2.0/3.0 100, 150, 500 and
  900 mA modes (R11 `set_sdp_current`, `smb-lib.c:958-1010`; `smblib_set_icl_current`, `:1090-1165`).
- **Watchdog.** `WD_CFG` and `SNARL_BARK_BITE_WD_CFG` bits (R11 `smb-reg.h:921-939`). Bark is `16 << field` seconds
  (R11 `qpnp-smb2.c:2157` writes `ilog2(bark / 16)`); bite field 3 is 8 s (`:247`); other bite values are printed raw.
  L612 clears both registers (`:843-847`).

## What is not read, and why

- Gauge SRAM (profile, learned capacity, ESR, cycle count): needs the memory-interface request and grant handshake,
  which writes `0x4400`-page registers (R11 `fg-util.c:266, 343` `fg_sram_write`/`fg_sram_read` and the IMA paths they use).
  Not done in a read-only round.
- RRADC `0x4500` (USB input voltage and current, charger die temperature, battery ID): conversions are started by
  writes. Not read.
- OTG, BATIF, DCIN and Qnovo pages, PD PHY `0x1700`: nothing the summary needs. The kernel grant covers
  `0x1000-0x16ff` as plan section 6 asked, but the crate reads only CHGR, USBIN and MISC.

The TI gauge on I2C bus 10 (`ti,bq27541-battery` at `0x55`), which stock Android reports, is the plan's stage 2 and
not part of this crate.
