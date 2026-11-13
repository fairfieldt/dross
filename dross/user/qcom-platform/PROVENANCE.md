# Source provenance

Register definitions, command DB layout, RPMh sequencing and board topology are
derived from Linux v6.12, commit
`adc218676eef25575469234709c2d87185ca223a`. The Rust implementation is GPL-2.0-only.
Source hashes are recorded in
`results/oneplus-6/port-20261111/storage/linux-reference.json`.

- [Command DB](https://github.com/torvalds/linux/blob/v6.12/drivers/soc/qcom/cmd-db.c):
  fixed header, resource entries and auxiliary-data offsets.
- [RPMh RSC](https://github.com/torvalds/linux/blob/v6.12/drivers/soc/qcom/rpmh-rsc.c):
  driver version/config, TCS layout, response-required messages, trigger ordering
  and completion handling. This implementation serializes one active TCS and
  bounds every wait instead of borrowing wake TCSes or waiting indefinitely.
- [RPMh domains](https://github.com/torvalds/linux/blob/v6.12/drivers/pmdomain/qcom/rpmhpd.c):
  firmware ARC level-to-corner mapping and SDM845 CX's MX parent.
- [RPMh regulators](https://github.com/torvalds/linux/blob/v6.12/drivers/regulator/qcom-rpmh-regulator.c):
  VRM voltage/mode/enable registers and PMIC4 mode encoding.
- [RPMh clocks](https://github.com/torvalds/linux/blob/v6.12/drivers/clk/qcom/clk-rpmh.c):
  XO resource and its ARC on-value.
- [SDM845 interconnect](https://github.com/torvalds/linux/blob/v6.12/drivers/interconnect/qcom/sdm845.c)
  and [BCM voter](https://github.com/torvalds/linux/blob/v6.12/drivers/interconnect/qcom/bcm-voter.c):
  UFS-to-DDR and CPU-to-UFS configuration paths, VCD grouping and vote encoding.
  The [ICC core](https://github.com/torvalds/linux/blob/v6.12/drivers/interconnect/core.c)
  uses INT_MAX for unknown initial average/peak bandwidth until sync; the
  [RPMh aggregation](https://github.com/torvalds/linux/blob/v6.12/drivers/interconnect/qcom/icc-rpmh.c)
  retains these floors, and BCM scalar generation saturates each component to
  14 bits. This owner holds saturated scalar votes until reset, preserving
  unknown inherited consumers. ACV uses the board's BIT3 mask with X=0,Y=8,
  never scalar bandwidth math.
- [SDM845 GCC](https://github.com/torvalds/linux/blob/v6.12/drivers/clk/qcom/gcc-sdm845.c),
  [RCG2](https://github.com/torvalds/linux/blob/v6.12/drivers/clk/qcom/clk-rcg2.c),
  [branches](https://github.com/torvalds/linux/blob/v6.12/drivers/clk/qcom/clk-branch.c)
  and [GDSC](https://github.com/torvalds/linux/blob/v6.12/drivers/clk/qcom/gdsc.c):
  owned UFS register offsets, inherited root force-enable, branch halt behavior
  and power-up completion.
- [SDM845 OnePlus board](https://github.com/torvalds/linux/blob/v6.12/arch/arm64/boot/dts/qcom/sdm845-oneplus-common.dtsi):
  LDO voltages, VIN-parent dependencies and interconnect supplies.

Stock OxygenOS 11.1.2.2 DTB and its matching project17819/hardware22 overlay
confirm the live-board resource ranges. Stock's `qcom,tcs-drv` exposes control
at `0x179e0000+0x100` and TCSes at `0x179e0d00+0x3000`, drv-id2 with active2,
sleep3, wake3 and control1. Its command-DB node references the SRAM pointer at
`0x0c3f000c+8`; neither that address nor the pointed table is inferred from
mainline's different reservation. Runtime evidence must establish the actual
table before any power request.

Physical cold inventory on 2026-11-11 established RSC version `0x00010100`
(v1.1), configuration `0x80008104` (16 commands/TCS and 8 TCSes for drv2), and
the runtime DB at `0x85fe0000` with exactly 3520 bytes (`0x0dc0`). The reserved
window is larger than the table. The inventory refused v1.1 until its register
layout was independently checked against official OnePlus source.

[OnePlus SDM845 Android 11](https://github.com/OnePlusOSS/android_kernel_oneplus_sdm845/tree/1f584f0fefc7a67853f95b00880847a0d4302d1c),
commit `1f584f0fefc7a67853f95b00880847a0d4302d1c`, supplies
`drivers/mailbox/qcom-rpmh-mailbox.c`, `drivers/soc/qcom/cmd-db.c` and
`drivers/clk/qcom/gcc-sdm845.c`. Its old TCS layout matches all 15 audited
constants. The driver also requires TCS status to indicate idle and checks each
command's issued/completed bits. Source hashes and the comparison are in
`oneplus-reference.json` and `stock-rsc-layout-checks.json` in the storage
evidence directory. Native power writes remain a separate acceptance step.

Read-only cohort1, frame016, established that the structurally valid firmware DB
has ACV auxiliary words `000f4240:000b0000` (unit1000000,width0,VCD11).
CN0 has `00008000:00050004` (unit32768,width4,VCD5). The BCM-voter mask
aggregation path never divides by unit or width, so zero width is legal for
ACV. Parsing exposes structural metadata separately; only explicit scalar
conversion requires nonzero dimensions. The board topology selects ACV's BIT3
mask path. Zero metadata never selects a mask resource by inference.

Optional inherited UFS inventory reads only CAP, VER, HCE, HCS, transfer/task
run-stop and doorbells, and IS. Offsets are pinned to
[UFSHCI](https://github.com/torvalds/linux/blob/v6.12/include/ufs/ufshci.h);
[ufshcd](https://github.com/torvalds/linux/blob/v6.12/drivers/ufs/core/ufshcd.c)
reads IS and doorbells normally and acknowledges IS only by an explicit write.
No clear-on-read error-history registers are included. Before mapping the page,
the code requires CFG_GDSCR77008 POWER_UP_COMPLETE(bit16), and both
AHB77010/AXI7700c ENABLE(bit0)=1 and CLK_OFF(bit31)=0. These come from
GCC-SDM845, GDSC's POLL_CFG_GDSCR path, and branch2 definitions. The successful
observation is not a long-lived power lease or SMMU/DMA authorization.
