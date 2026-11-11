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

The platform owner, rather than this library, must reconcile stock firmware's
live handoff with these descriptions before issuing powered capabilities.
Android sysfs inventory confirms touch at `a90000.i2c/3-0020` and speaker at
`890000.i2c/2-003a`; it does not prove loaded GENI firmware or sensor operation.
