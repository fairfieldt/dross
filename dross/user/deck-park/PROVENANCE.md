# Storage shutdown references

The Rust implementation is original MIT code using standard register meanings
and bounded shutdown ordering. No Linux implementation body is imported.

The primary NVMe reference is [NVM Express Base2.3, ratified2025-08-01](https://nvmexpress.org/wp-content/uploads/NVM-Express-Base-Specification-Revision-2.3-2025.08.01-Ratified.pdf):
controller properties `CAP`, `CC`, `CSTS` and `INTMS` (Figures36,39,41,42),
normal PCIe shutdown (§3.6.1) and controller reset (§3.7.2.1). It defines
normal shutdown completion independently of disabling the controller and
prohibits `INTMS` access while MSI-X is configured. The owner leaves INTMS
entirely untouched and checks the PCI INTx/MSI/MSI-X delivery controls instead.
CAP.TO is recorded, but this
owner deliberately fails after a shorter2-second disable budget if hardware
requires longer. There is no forced timeout fallback. The5-second normal
shutdown budget follows Linux's default shutdown timeout; an actual controller
requiring longer remains unsupported rather than having its flush interrupted.

Linux references are pinned to
[`5619b098e2fbf3a23bf13d91897056a1fe238c6d`](https://github.com/torvalds/linux/tree/5619b098e2fbf3a23bf13d91897056a1fe238c6d):

- [`drivers/nvme/host/core.c`](https://github.com/torvalds/linux/blob/5619b098e2fbf3a23bf13d91897056a1fe238c6d/drivers/nvme/host/core.c):
  `nvme_disable_ctrl(...,true)` requests normal shutdown and waits for SHST;
  the false branch clears EN and waits for RDY0. This owner executes both in
  that order, with strict local deadlines and no queue/data commands.
- [`drivers/nvme/host/pci.c`](https://github.com/torvalds/linux/blob/5619b098e2fbf3a23bf13d91897056a1fe238c6d/drivers/nvme/host/pci.c):
  `nvme_dev_disable` quiesces queues/controller, frees PCI IRQ vectors and
  disables the PCI function. It does not require an INTMS register access.
  Our owner has no OS queues to cancel and separately requires EN/RDY zero
  before disabling checked PCI delivery/BME.
- [`include/linux/nvme.h`](https://github.com/torvalds/linux/blob/5619b098e2fbf3a23bf13d91897056a1fe238c6d/include/linux/nvme.h):
  register offsets and bit definitions.
- [`drivers/mmc/host/sdhci.c`](https://github.com/torvalds/linux/blob/5619b098e2fbf3a23bf13d91897056a1fe238c6d/drivers/mmc/host/sdhci.c):
  `sdhci_reset` uses RESET_ALL and a100ms completion deadline, and documents
  SD bus power off. `sdhci_card_busy` samples DAT0. This owner additionally
  refuses busy/inhibited transfers before reset and proves power/clocks off.
- [`sdhci.h`](https://github.com/torvalds/linux/blob/5619b098e2fbf3a23bf13d91897056a1fe238c6d/drivers/mmc/host/sdhci.h),
  [`sdhci-pci-core.c`](https://github.com/torvalds/linux/blob/5619b098e2fbf3a23bf13d91897056a1fe238c6d/drivers/mmc/host/sdhci-pci-core.c)
  and [`sdhci-pci.h`](https://github.com/torvalds/linux/blob/5619b098e2fbf3a23bf13d91897056a1fe238c6d/drivers/mmc/host/sdhci-pci.h):
  register definitions, slot-info decoding and exact O2 SEABIRD1 identity.
- [`sdhci-pci-o2micro.c`](https://github.com/torvalds/linux/blob/5619b098e2fbf3a23bf13d91897056a1fe238c6d/drivers/mmc/host/sdhci-pci-o2micro.c)
  identifies vendor initialization paths. No vendor PLL/RF/card-start sequence
  is copied or run by this one-way park owner.

[TI's primary SDMMC register reference](https://software-dl.ti.com/simplelink/esd/simplelink_wifi_sdk/10.10.00.18/exports/docs/driverlib/cc35xx/register_descriptions/SDMMC.html#PSTATE)
also documents standard Present State DAT-line-active bit2 alongside command/
data inhibit and read/write activity. It corroborates the conservative bit2
idle check; TI-specific registers are not used. The
[SD Association host-controller archive](https://www.sdcard.org/downloads/pls/archives/)
identifies the SDHCI3.00 register family; no licensed PDF is vendored.

SHA256 of the locally reviewed, unmodified Linux reference files:

```text
4be6aab584ceef8fbf48b0879f1bf88e3d7a1ca18620aa6b34406a5b038c3517 drivers/nvme/host/core.c
1b7e80814a6c887f793d9f0b686a8cd788fe8392ca689ef0ec3306b2dcdd9c24 drivers/nvme/host/pci.c
0ad73c691e20c670fec8bf188f9ae4f92fa87c51629b3199dc31255cdac70d97 include/linux/nvme.h
2bc993926b98589058db7709f772df8594c5473efc88a3ba3a1863530b5bf6d4 drivers/mmc/host/sdhci.c
09a4e8e970f2ef79477ac5cfff4df8d2f39112489572af9990f6a3b8a619dffc drivers/mmc/host/sdhci.h
9d5870c105b7d22f2d50797a1ed0cd726fb329acac8b6addad31fc4bc065942c drivers/mmc/host/sdhci-pci-core.c
7f7ee158fca706aeb28c348d9d86a91aa0b220621122a5219ea414bfcaa4122f drivers/mmc/host/sdhci-pci.h
8381112b6f6754a45e14c56df43fe364083c6de3abe732c03b8b73865ad5bf01 drivers/mmc/host/sdhci-pci-o2micro.c
```

No primary AMD1022:790e documentation has established that a generic i8237
mask proves every DMA path in that bridge stopped. The ISA function remains
untouched and unsupported. There are no class-based exemptions in this owner.

The exact O2 SEABIRD1 may report SDHCI4.00 while operating in the legacy mode.
Linux `sdhci_enable_v4_mode` explicitly sets HOST_CONTROL2.V4_MODE; its
`sdhci_pci_o2_ops` still calls common `sdhci_reset` and does not install CQE or
opt into v4 mode. SD-Express setup in that source applies to other GG8 IDs.
A qualified4.00 park therefore requires host2 zero, SDMA or 32-bit ADMA2
selected, card-detect test off, no UHS2/ADMA3/VDD2/HS400 capabilities and no CQE
interrupt state before any writes. A card may be present and powered with its clock
running (firmware leaves it so when the card is in: present `01ff0000`, power `0f`,
clock `0407`, host `12`, boot pf-s3-1 of 2026-11-09), but only with no command/data
inhibit, no transfer and DAT0 high at that moment; RESET_ALL then turns bus power and
clocks off without a card command.
It then requires the same reset/interrupt/BME proofs plus repeated mode checks.
This does not support active v4 engines or a new storage data path.

Native acceptance: `results/deck-20261104/boot83/native-latest-log.txt`
records frozen binary`07ed1a1231f40b14ea99005746e0cf4b7724ecd8ea8c434109dbfa0cb18e0b5b`
passing both controller quiesce/reset, PCI interrupt disable, BMEoff/readback and
retained ownership. NVMe normal shutdown completed before EN/RDY zero; the
O2 SD4.00 controller was empty/unpowered with v4 mode clear. Twenty-five host
tests and native release compilation also pass. No actual S3/resume or ISA
quiesce acceptance is inferred from this storage-only result.
