# FU740 Ethernet

The implementation uses the published Cadence register layout and the sequencing
in these primary sources. It does not incorporate the Linux or U-Boot runtime.

- SiFive FU740-C000 Manual v1p6, chapters 7, 14 and 22:
  https://sifive.cdn.prismic.io/sifive/1a82e600-1f93-4f41-b2d8-86ed8b16acba_fu740-c000-manual-v1p6.pdf
- Linux v6.12 `drivers/net/ethernet/cadence/macb.h` and `macb_main.c`:
  https://github.com/torvalds/linux/blob/v6.12/drivers/net/ethernet/cadence/macb.h
  https://github.com/torvalds/linux/blob/v6.12/drivers/net/ethernet/cadence/macb_main.c
  `gem_mdc_clk_div`, `macb_dbw`, `macb_configure_dma`, `macb_reset_hw`,
  `macb_halt_tx`, `fu540_macb_tx_set_rate`, `gem_rx`, and TX descriptor ownership.
- U-Boot v2025.01 `drivers/net/macb.c`, `_macb_halt` and `_macb_send`:
  https://github.com/u-boot/u-boot/blob/v2025.01/drivers/net/macb.c

The manual identifies the GEM as an L2 master (table 72); that alone has not yet
been accepted as sufficient proof of coherent DMA. Linux's FU740 GEM device-tree
node has no `dma-coherent` property. Native DMA therefore requires a separate
platform attestation, `gem-dma-coherent 1`, in addition to an explicit physical
DMA resource. The driver does not infer coherence from PCIe. Its abstract
Hardware release/acquire interface permits a future cache maintenance adapter.

The driver deliberately chooses 32-bit addressing with ordinary 8-byte DMA
descriptors and requires the entire allocation below 4 GiB. FU740 supports this
mode; it is selected explicitly in DMACFG. It uses 16 RX descriptors, 8 TX
descriptors, one complete Ethernet frame per 2048-byte buffer, normal FCS handling
and hardware TX padding. Checksum, VLAN, jumbo and timestamp offloads are disabled.

Halt disables reception, requests THALT, bounds the wait for TSR.TGO to clear,
then disables transmit and verifies NCR before clearing queue addresses. This
follows the Linux and U-Boot teardown convention. A halt timeout never authorizes
DMA reclamation; the native allocation's Drop only closes mappings/handles and
leaves the kernel pin ledger intact. Physical verification remains necessary.
