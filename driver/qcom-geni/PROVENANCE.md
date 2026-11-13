# Source provenance

The implementation follows Linux v6.12 commit
`adc218676eef25575469234709c2d87185ca223a`, under GPL-2.0-only.
Downloaded reference hashes are in
`results/oneplus-6/port-20261111/touch/linux-reference.json`.

- [GENI I2C](https://github.com/torvalds/linux/blob/v6.12/drivers/i2c/busses/i2c-qcom-geni.c):
  I2C opcodes, STOP_STRETCH, timing, FIFO service and abort behavior.
- [GENI SE](https://github.com/torvalds/linux/blob/v6.12/drivers/soc/qcom/qcom-geni-se.c)
  and [register definitions](https://github.com/torvalds/linux/blob/v6.12/include/linux/soc/qcom/geni-se.h):
  packing, protocol/FIFO handoff, clock/IRQ setup and MMIO layout.
- [RMI I2C](https://github.com/torvalds/linux/blob/v6.12/drivers/input/rmi4/rmi_i2c.c):
  page selection and packet transfers.
- [RMI core](https://github.com/torvalds/linux/blob/v6.12/drivers/input/rmi4/rmi_driver.c):
  PDT entries, packet-register descriptor format and logical register offsets.
- [RMI F01](https://github.com/torvalds/linux/blob/v6.12/drivers/input/rmi4/rmi_f01.c):
  configured/no-sleep and status semantics.
- [RMI F12](https://github.com/torvalds/linux/blob/v6.12/drivers/input/rmi4/rmi_f12.c):
  descriptor discovery, control8 geometry and eight-byte sensed objects.
- [OnePlus board](https://github.com/torvalds/linux/blob/v6.12/arch/arm64/boot/dts/qcom/sdm845-oneplus-common.dtsi)
  and [SDM845 topology](https://github.com/torvalds/linux/blob/v6.12/arch/arm64/boot/dts/qcom/sdm845.dtsi):
  I2C12, client address, rails, pins and attention interrupt.

`src/uart.rs` follows these files at the same commit, fetched from
`https://raw.githubusercontent.com/torvalds/linux/adc218676eef25575469234709c2d87185ca223a/<path>`:

| Path | Bytes | SHA-256 |
| --- | --- | --- |
| `drivers/tty/serial/qcom_geni_serial.c` | 50786 | `276ca42cea3e8f6b4c5964de2e7e22b580c328a95572391aa11b5a8d250615b8` |
| `drivers/soc/qcom/qcom-geni-se.c` | 29326 | `cef40d1bafcd815fe13d1d2eb12c4c1b7ce8df7c07fc7edddb942dcb0ab10271` |
| `include/linux/soc/qcom/geni-se.h` | 15995 | `bc333bc0de0d77043bf6e5b276fb96a08b42004585d86a3bcc3cc612391c4092` |

From them: UART register offsets and fields, port setup, termios (8N1,
CTS mask, divider from `get_clk_div_rate`), manual RFR, FIFO TX/RX service,
stale count, watermarks, cancel/abort, error counting (the loopback
register is written 0, as `set_termios` without `TIOCM_LOOP`); and
`geni_se_init`, `geni_se_config_packing` and the common register layout.

The platform owner, rather than this library, must reconcile stock firmware's
live handoff with these descriptions before issuing powered capabilities.
Android sysfs inventory confirms touch at `a90000.i2c/3-0020` and speaker at
`890000.i2c/2-003a`; it does not prove loaded GENI firmware or sensor operation.

The native OnePlus board uses the exact R11
[`pinctrl-sdm845-v2.c`](https://github.com/OnePlusOSS/android_kernel_oneplus_sdm845/blob/1f584f0fefc7a67853f95b00880847a0d4302d1c/drivers/pinctrl/qcom/pinctrl-sdm845-v2.c)
match `qcom,sdm845-pinctrl-v2`. Its SHA256 is
`c3fcc8d84c04a00c67e8c4ed6284275f0750824df1c0e9d680c5aa608fa6b324`.
GPIO88 and125 are EAST;49/50/99 NORTH. The prior non-v2 table is unsuitable
for this FDT even though most register fields and some pin rows agree.
Source oracles now test this compatible-to-table relationship explicitly.
