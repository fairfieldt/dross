# Source provenance

The arbiter layout, command word, status handling and channel-map rules follow the SPMI PMIC arbiter driver
as used on this phone, under GPL-2.0-only:

- OnePlus kernel "R11", commit `1f584f0fefc7a67853f95b00880847a0d4302d1c`,
  [`drivers/spmi/spmi-pmic-arb.c`](https://github.com/OnePlusOSS/android_kernel_oneplus_sdm845/blob/1f584f0fefc7a67853f95b00880847a0d4302d1c/drivers/spmi/spmi-pmic-arb.c),
  SHA256 `3dcf91e2c046211c304f821de010bef7060f0475fbd02d19a9f42a3d6754ee68`.
  Matches the stock tree's `qcom,spmi-pmic-arb` node (`results/oneplus-6/port-20261111/wifi/rfsa-inputs/stock-input.dtb`,
  `/soc/qcom,spmi@c440000`: core `0x0c440000+0x1100`, chnls `0x0c600000+0x2000000`, obsrvr `0x0e600000+0x100000`,
  intr `0x0e700000+0xa0000`, cnfg `0x0c40a000+0x26000`, `qcom,ee 0`, `qcom,channel 0`, interrupt SPI 481).
- Linux v6.12, commit `adc218676eef25575469234709c2d87185ca223a`,
  [`drivers/spmi/spmi-pmic-arb.c`](https://github.com/torvalds/linux/blob/v6.12/drivers/spmi/spmi-pmic-arb.c),
  SHA256 `37913bfb3d7678bbb87f4f4ab6445d1910bd6d1259c7f6a45ce3970a62c7c0f2`.

`tools/check-arbiter.py --r11 FILE --ml FILE` verifies both hashes and compares every offset, stride, opcode,
status bit and rule below with the C text (55 comparisons); a mutated crate fails it.

What is taken from them:

- Version register at core `+0x0`; v5 layout from `0x50000000` (`PMIC_ARB_VERSION_V5_MIN`).
- Channel map (APID to PPID, interrupt-owner flag bit 24) at core `+0x900 + 4n`; write-owner table at cnfg
  `+0x700 + 4n`, owner in bits 2:0; the table is walked to the end of the core window (`0x1100`, 512 entries), as R11 does.
  Linux v6.12 limits the walk with the `FEATURES` register (`0x4`), which this crate does not read.
- Duplicate PPIDs: the first mapping stands unless a later one is owned by this EE (`pmic_arb_read_apid_map_v5`).
- Observer read channel `obsrvr + 0x10000*ee + 0x80*apid`; write channel `chnls + 0x10000*apid`; registers
  `CMD 0x00`, `STATUS 0x08`, `WDATA0/1 0x10/0x14`, `RDATA0/1 0x18/0x1c`.
- Command word `(opcode << 27) | ((addr & 0xff) << 4) | (bytes - 1)`; extended read-long is 1, write-long is 0.
- Status bits done, failure, denied, dropped; tested in that order (done first, then denied, failure, dropped).
- Polling: R11 allows 100 polls of 1 us, Linux v6.12 1000; the engine uses 1000.
- A write needs this EE to own the channel (R11 `pmic_arb_mode_v2`, Linux `pmic_arb_offset_v5`).

Differences from the drivers, on purpose: no non-data commands (reset, sleep, shutdown, wakeup); the transport
refuses any write that touches a peripheral's offset `0xd0` (the unlock register); a transaction may not cross a
256-register peripheral page.

The inventory read table in `src/inventory.rs` comes from `dross/phone/plans/buttons-vibration-led.md` sections 4
and 11 (R11 `qpnp-power-on.c` SHA256 `348ac68806a3fe136ac6ae47aa59498f20872b879500759086b575e0652bf9ae`; Linux v6.12
`pinctrl-spmi-gpio.c`, `leds-qcom-lpg.c`; R11 `leds-qpnp-haptics.c`).

## LED sequence (R11 stock driver)

led-2 and led-3 (results/oneplus-6/port-20261111/buttons/) showed Linux v6.12's LPG enable sequence does not match this
phone: the enable control reads back only its source bit. The LED now follows the R11 drivers that run on it:

- [`drivers/pwm/pwm-qpnp.c`](https://github.com/OnePlusOSS/android_kernel_oneplus_sdm845/blob/1f584f0fefc7a67853f95b00880847a0d4302d1c/drivers/pwm/pwm-qpnp.c),
  SHA256 `e9501efffbb76969e44695c4bc1a9ced9663815eed06f5a5c41e94a31e23cc9b`: LPG-lite subtype 0x11, control bits (high 7, low 6, source 2; no output bit), size and clock fields,
  value then sync, value again after enable, glitch removal set after the PWM runs.
- [`drivers/leds/leds-qpnp.c`](https://github.com/OnePlusOSS/android_kernel_oneplus_sdm845/blob/1f584f0fefc7a67853f95b00880847a0d4302d1c/drivers/leds/leds-qpnp.c),
  SHA256 `e2fa441091b28856ba68b2bad28c0c6a4779fcef4557894313f6b5d452102996`: `qpnp_rgb_init` (TRILED source select = phone supply), `qpnp_rgb_set` (pwm_config, enable bit, pwm_enable).

`tools/check-controls.py --lpg --haptics --pwm --leds` compares 53 facts.
