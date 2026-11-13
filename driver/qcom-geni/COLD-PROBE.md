# Fixed OnePlus cold touchscreen probe

This source adds a separate fixed `TOUCH_COLD=5` authority,
`resource/qcom-touch-cold-power`, through existing syscall 151 (`PLATFORM_POWER_ACQUIRE`). Profile4 remains
read-only. Both grades share the same Touch coordinator and lease slot; mixed
acquisition refuses before the guard factory or hardware access. A failed or
completed cold attempt cannot be retried through profile4.

The actual cold pin, supply, reset and I2C operation has **not** been physically
qualified. Cold1 reached Vio and failed with a deferred external error: my
earlier source oracle used the non-v2 pin table despite the actual v2 FDT.
GPIO88 belongs at EAST3558000 and125 at EAST357d000, rather than the old
SOUTH/NORTH pages. No PDT was read. Corrected source keeps strict readbacks,
guards and failure custody; the next physical test is RO4 inventory only.
 Host source/fault models and an AArch64 kernel build are the current
validation. The parent owns physical qualification after reviewing the immutable
manifest in `results/oneplus-6/port-20261111/touch/ownership/`.

The actual handed FDT must supply the full known child/pin/supply metadata.
Unknown additional child fields, supplies or GPIOs refuse the cold grade while
preserving profile4. Live preflight requires stable CXO19.2MHz bank0/selector0,
idle I2C firmware3, 32-bit/16-deep FIFOs, no DMA/GSI owner, bus-pin OE0 and GPIO
mux0 for88/99/125. Five extra INTR_CFG reads require bits0/8 clear before pad,
analog or reset mutation; no IRQ/status or direct-selector register is written.

`qcom_touch.rs` pins a pending owner before cold mutations. It retains the actual
controller, fixed masked INTID389 binding, source/pin snapshots and completed
identity until reset. The IRQ claim never enables, routes, changes trigger,
ACKs or clears pending. It refuses an existing/active/enabled source. Every
post-reservation failure keeps the source reserved. An unexpected interrupt or
later enable/readback mismatch quarantines the actual cold receipt.

The sequence follows the pinned OnePlus R11 GPIO and Synaptics source:

1. Configure GPIO49/50 to qup12,2mA,bias-disabled, preserving OE0.
2. Assert reset99 low, output latch before output-enable.
3. Through the sole RSC, hold BOB3600mV/AUTO/enable and LDO28
   3008mV/HPM/enable, requiring actual acknowledgements.
4. Wait10ms; drive GPIO88 high; wait10ms; reset99 high10ms,
   low10ms, then high. Apply ts_active GPIO99/125,16mA,pull-up,
   retaining reset output and attention input. Wait100ms.
5. Recheck source/pins. The guarded private PIO adapter permits only the
   source-defined setup/FIFO/primary IRQ registers and fixed slave0x20.
   It programs local selector0, serial clock0x21 and the sourced400kHz timing;
   no RCG/DFS, controller firmware, DMA address or global reset is changed.
6. Read at most four page0 PDT entries, F01 status and the R11 eight-byte
   product query at QueryBase+11. Only page-select/read-pointer writes are
   emitted. No F01/F12 configuration, calibration or firmware command occurs.

Success requires known idle completion, final source/readback and healthy
publication of the actual profile5 lease. The shared5s guard is borrowed from
the existing actual operation; each write, wait and poll checks its live ticket
and deadline. The outer accepted18s watchdog remains armed with no pets/disarm.
Errors poison and retain owners, including partial transitions; the portable
controller gets at most one bounded abort and never retries a transfer.

The source oracles compile actual pinned R11 TLMM/power/SE-init C functions.
`check-cold-platform.py` compiles the actual cold sequence/PDT/PIO-gate functions
with recording boundaries and injects failure at each model operation.
`check-masked-irq.py` compiles normal and masked GIC source, modeling only
register/IAR/EOI endpoints. `check-touch-grade.py` compiles the actual negative
acquire/cache paths; it never creates a successful power owner.

Native checker configuration:

```text
native-check qcom-touch-cold-check 0 @resource/qcom-touch-cold-power=resource/qcom-touch-cold-power
```

This first probe establishes identity and transport only. Touch contacts, F12
configuration, a continuing input service and any later read ABI require their
own qualified integration.
