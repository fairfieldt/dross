# Native Unmatched board readings

`rv-board` reads the TMP451 at I2C address `0x4c` and the DA9063 at `0x58`.
It uses the FU740's OpenCores I2C master at `0x10030000`, with aligned 32-bit
register accesses, 100 kHz SCL and bounded polling. It does not bind interrupts
or use DMA. The platform supplies:

```
resource/i2c0   exclusive MMIO resource handle
i2c0           0x10030000 0x1000
i2c0-hz        current I2C input/bus clock in Hz, decimal
```

An already busy controller
or enabled interrupt owner is refused without changing registers. A register
read uses a pointer write and repeated START; only the last byte receives NACK.
Normal and failed transactions issue a bounded STOP. Arbitration loss releases
ownership without sending STOP onto another master's transaction. A failed STOP
faults the claim and prevents further traffic. It leaves the pending STOP and
controller enabled because disabling mid-byte can hang the bus. With successful
STOP, shutdown restores the saved prescaler and enable state before unmapping.

TMP451 readout checks manufacturer ID and reads the current configuration
without changing it. It reads each high/low temperature pair consecutively so
both bytes come from the same conversion. Values use units of 1/16 degree C;
extended range applies the device's 64-degree offset. It does not read the
alarm-clearing status register or change thresholds, conversion rate or mode.

DA9063 readout saves PAGE_CON, selects page 2 to read device/variant identity,
then page 0 for CONTROL_E and six binary RTC calendar bytes. Page selection
temporarily disables repeat-write and automatic page-revert modes, preserving
other bits, and restores the original byte on both success and failure. An
unsuccessful restore is an error. RTC decoding checks RTC_EN, RTC_READ, time
bounds, month length and leap day. A disabled/uninitialized RTC is reported as
invalid. There are no regulator, voltage, interrupt, alarm, reboot, reset,
shutdown or power-button commands.

`rv-rtc-set` sets the clock: `rv64/run-unmatched.py` answers its prompt with the host's
time, on the second. `sensors::set_rtc` writes COUNT_S..COUNT_Y as one burst, keeping
COUNT_Y's MONITOR bit, and sets CONTROL_E's RTC_EN only if it is clear. `RegisterBus`
can write only PAGE_CON, those counters and CONTROL_E. The tool reads the time back
and checks that it ticks across 3 s.

The I2C and PMIC code is the `fu740-board` crate, shared with the kernel, which reads
the clock once at boot (`rtc_seconds` in `kernel/src/platform/rv64/devices.rs`) as x86
reads CMOS, before it grants the bus to anyone. A valid time from 2020 on sets the boot
epoch, which reaches `SYSTEM_INFO`, `$boot-epoch`, unixd and fsd. Otherwise the boot epoch
comes from the bundle's `boot-epoch` module, as before: the time it was packed.

Standalone launch consumes the kernel's stable binary bootstrap followed by the
named platform message, then calls System exit after all I2C objects and mappings
have been dropped. A supervised named bootstrap returns through normal process
exit instead. This behavior shares `rv-storage::platform`.

```
cargo build --release --target riscv64gc-unknown-none-elf -p rv-board
cargo test -p fu740-board --target aarch64-apple-darwin
```

The host tests cover command sequencing, bounds, prescaler rounding,
NACK/arbitration/timeout paths, restoration, temperature pairs and units,
DA9063 page restoration on read failure, RTC validation, calendar conversion and
the exact writes `set_rtc` makes.

References:

- SiFive FU740-C000 manual, chapter 18 (I2C registers and safe enable changes).
- [TI TMP451 datasheet](https://www.ti.com/lit/ds/symlink/tmp451.pdf), register map and temperature-byte locking.
- [Linux OpenCores I2C driver](https://github.com/torvalds/linux/blob/master/drivers/i2c/busses/i2c-ocores.c).
- [Linux DA9063 register definitions](https://github.com/torvalds/linux/blob/master/include/linux/mfd/da9063/registers.h).
- [Linux DA9063 I2C page selection](https://github.com/torvalds/linux/blob/master/drivers/mfd/da9063-i2c.c).
- [Linux DA9063 RTC driver](https://github.com/torvalds/linux/blob/master/drivers/rtc/rtc-da9063.c).
