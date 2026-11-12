# OnePlus controller read-only telemetry

The first physical controller qualification passed on the OnePlus 6 A6003,
OOS11.1.2.2. The actual ABL-handed FDT enabled I2C12 and contained one Synaptics
child. Four RPMh acknowledgements, idle I2C firmware revision0x300 and stable
clock votes were observed. DFS control0x21 prevented inferring the core clock
from static RCG configuration. No analog, GPIO, RCG, DFS, reset or I2C writes
were performed. Evidence: `results/oneplus-6/port-20261111/touch-controller-1/`.

The second qualification retains that same kernel-owned profile4, single
power coordinator, fixed5s operation guard and outer18s reset guard. It adds:

- Actual handed-FDT child/address/GPIO/interrupt-parent checks, unique dynamic
  supply/pinctrl references and exact pin state declarations. No DTB hash grants
  authority. Disabled base controllers retain the original controller-only grade.
- Five fixed GPIO pages, admitted only after both every FDT RAM range and the
  original managed/releasable allocator geometry exclude them. Only GPIO49/50,
  88,99,125 CTL, IO and fixed INTR_CFG words are read. No IRQ status,
  acknowledge or direct-selector register is touched.
- Two equal snapshots of GENI SE_CLK_SEL0x7c, SER_M_CLK_CFG0x48, DFS target bank0
  and the currently selected bank. Selected-bank0 duplicate reads are elided.
  Only a known CXO selector with nonfractional mode and HID0/1 is labelled
  19.2MHz. Other sources remain unqualified. Serial divider/enable stay raw;
  this check does not infer SCL frequency or change the selected bank.

The source definitions are pinned to OnePlus R11 commit
`1f584f0fefc7a67853f95b00880847a0d4302d1c`: clk-rcg2.c SE_PERF_DFSR,
SE_PERF_M_DFSR, SE_PERF_N_DFSR and clk_rcg2_calc_rate; qcom-geni-se.h
SE_GENI_CLK_SEL/GENI_SER_M_CLK_CFG; i2c-qcom-geni.c qcom_geni_i2c_conf;
pinctrl-sdm845-v2.c tile/stride tables matched to the actual compatible. `tools/check-platform.py` compiles the
actual C rate/configuration functions and macros. The configuration C test
uses a recording model; it performs no physical controller writes.

The actual overlay's avdd voltage `0x002de600` is **3,008,000 microvolts**.
The same value is LDO28's maximum; minimum `0x002b9440` is2,856,000.
Earlier notes and the deferred pure plan incorrectly said3,000,000. New evidence
records correct that conversion without altering the old acceptance manifest.
The deferred analog floor is3008mV; no native path calls it in these cohorts.
GPIO output latches do not measure rail voltage or establish a ready sensor.

## Reproduce without phone operations

Use the active parent build inputs explicitly from the same owned worktree:

```sh
fdtoverlay -i dross/target/port-integration/dross-enchilada.dtb \
  -o dross/target/phone-geni-ownership/handed-overlay5.dtb \
  dross/target/phone-bringup/stock-dtbo/entry-05.dtbo
python3 driver/qcom-geni/tools/check-kernel-platform.py \
  --tree dross/target/port-integration/dross-enchilada.dtb \
  --handed-tree dross/target/phone-geni-ownership/handed-overlay5.dtb \
  --out dross/target/phone-geni-ownership/kernel-host
python3 driver/qcom-geni/tools/check-platform.py \
  --references dross/target/phone-geni-ownership/reference \
  --out dross/target/phone-geni-ownership/oracle
```

This generated overlay fixture tests the production parser against the expected
board lineage. Only the actual runtime FDT and physical snapshot qualify the
phone. A source/C/host test is not evidence of sensor communication.

## Next peripheral boundary (proposal only)

Prefer bounded kernel-owned PIO/I2C transport and userspace RMI4 parsing.
A raw4KiB GENI mapping exposes DMA address/control registers and is unsuitable
as a PIO-only capability. No new syscall, I2C authority or user MMIO grant is
implemented here. Future transport must retain actual power/analog receipts,
known source/bank and pin qualification, a masked kernel-owned INTID389 binding,
process/epoch custody and finite transfer deadlines. Before any write it must
also verify the hardware FIFO width is32bits, rather than checking depth alone.
GPIO125 attention is a TLMM GPIO, not GIC125. No reset, calibration, firmware
upload, speaker enable or DMA route is implied by these observations.

## Corrected v2 tile selection

The first cold probe exposed a source-selection error: the earlier oracle used
`pinctrl-sdm845.c`, whose match is the non-v2 compatible, while the actual FDT
requires `qcom,sdm845-pinctrl-v2`. The matching R11
`pinctrl-sdm845-v2.c` puts GPIO88 and125 in EAST. GPIO49/50/99 remain NORTH.
The correct pages are3931000,3932000,3558000,3963000,357d000. Earlier raw
GPIO88/125 telemetry came from incorrect tiles and does not establish their
state. Old evidence is preserved; it is superseded for those two addresses.

Corrected RO inventory reads +0/+4/+8 once on those five pages and records
INTR_CFG bits0/8. RO inventory is observation only; cold initialization still
requires both bits clear and separate reviewed profile5 authority. The source
oracle checks the driver's compatible and derives each pin's tile from its
actual PINGROUP row; it explicitly rejects the non-v2 driver table.
