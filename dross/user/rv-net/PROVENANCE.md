# FU740 Ethernet

The implementation uses the published Cadence register layout and the sequencing
in these primary sources. It does not incorporate the Linux or U-Boot runtime.

- SiFive FU740-C000 Manual v1p6, chapters 7, 14 and 22:
  https://sifive.cdn.prismic.io/sifive/1a82e600-1f93-4f41-b2d8-86ed8b16acba_fu740-c000-manual-v1p6.pdf
- Linux v6.12 `drivers/net/ethernet/cadence/macb.h` and `macb_main.c`:
  https://github.com/torvalds/linux/blob/v6.12/drivers/net/ethernet/cadence/macb.h
  https://github.com/torvalds/linux/blob/v6.12/drivers/net/ethernet/cadence/macb_main.c
  `gem_mdc_clk_div`, `macb_dbw`, `macb_configure_dma`, `macb_reset_hw`,
  `macb_halt_tx`, `fu540_macb_tx_set_rate`, `gem_rx`, `macb_set_rx_mode`,
  and TX descriptor ownership.
- U-Boot v2025.01 `drivers/net/macb.c`, `_macb_halt` and `_macb_send`:
  https://github.com/u-boot/u-boot/blob/v2025.01/drivers/net/macb.c

The manual describes the inclusive L2 as the system coherence hub (§1.5) and
identifies GEMGXL as L2 master 11 (table 72). Linux v6.12 RISC-V selects
ARCH_DMA_DEFAULT_COHERENT; of_dma_is_coherent walks the DMA parents, honors an
explicit dma-noncoherent override, and otherwise returns dma_default_coherent.
Thus the lack of a dma-coherent property in the FU740 GEM node does not imply
noncoherence. These sources together support the inference that this particular
FU740 GEM attachment uses coherent DMA:

- https://github.com/torvalds/linux/blob/v6.12/arch/riscv/Kconfig
- https://github.com/torvalds/linux/blob/v6.12/drivers/of/address.c
- https://github.com/torvalds/linux/blob/v6.12/arch/riscv/mm/dma-noncoherent.c
- https://github.com/torvalds/linux/blob/v6.12/arch/riscv/boot/dts/sifive/fu740-c000.dtsi

Native DMA still requires a separate platform attestation, gem-dma-coherent 1,
in addition to an explicit physical DMA resource. The platform must match this
FU740 integration and reject a conflicting dma-noncoherent property. This does
not provide DMA address isolation, and the driver does not infer coherence from
PCIe. Physical descriptor and packet tests remain necessary. Its abstract
Hardware release/acquire interface also permits a cache maintenance adapter for
a different integration without silently treating noncoherent memory as coherent.

The driver deliberately chooses 32-bit addressing with ordinary 8-byte DMA
descriptors and requires the entire allocation below 4 GiB. FU740 supports this
mode; it is selected explicitly in DMACFG. It uses 16 RX descriptors, 8 TX
descriptors, one complete Ethernet frame per 2048-byte buffer, normal FCS handling
and hardware TX padding. Multicast reception uses the all-multicast hash filter,
matching the existing USB ECM adapter, because OETH v1 has no membership RPC and
the native IPv6 stack needs NDP. Checksum, VLAN, jumbo and timestamp offloads are disabled.

Halt disables reception, requests THALT, bounds the wait for TSR.TGO to clear,
then disables transmit and verifies NCR before clearing queue addresses. This
follows the Linux and U-Boot teardown convention. A halt timeout never authorizes
DMA reclamation; the native allocation's Drop only closes mappings/handles and
leaves the kernel pin ledger intact. Physical verification remains necessary.

The optional bounded DHCP bootstrap uses the BOOTP/DHCP field layout in
[RFC 2131](https://www.rfc-editor.org/rfc/rfc2131.html), especially §4.4.1 and
tables 4–5, and the option encodings in
[RFC 2132](https://www.rfc-editor.org/rfc/rfc2132.html), §§3 and 9. It checks
IPv4 and UDP checksums and rejects fragmented replies, malformed/duplicate
critical options, a different transaction or a different client address. It is
an acceptance bootstrap with bounded retries and a short session, without
lease renewal, rebinding, saved leases or BOOTP option overloading. It never
chooses an unleased local address as a fallback.
