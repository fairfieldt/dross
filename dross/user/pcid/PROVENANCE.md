# PCI power references

The Rust helper is a native adapter, with Linux's PCI save/restore ordering
as its primary reference. No Linux C translation unit is compiled here.
Baseline: Linux 7.3-rc7 commit `24a19b953e2a`.

| Primary source | SHA256 | Used for |
|---|---|---|
| `drivers/pci/pci.c` | `2f6da9a32c065e36bc882133ff675f7f990ac0c8d29302e3849f6ddb4677b518` | D0 transition, bridge/header restore, BAR-before-command ordering, PCIe control words |
| `drivers/pci/pcie/aspm.c` | `a8c25f8486374d57ad02cf65e9277253055f9541b611e9e39aa04184724681a8` | Paired parent/child L1SS timing and ASPM ordering |
| `drivers/pci/pcie/dpc.c` | `df2f8978283e7c48a792ae8ed7db236132aa1726491c8fccec4eb0dc17ca88a6` | Save/restore DPC control, excluding status |
| `include/uapi/linux/pci_regs.h` | `51d2a1344da2a56e913e9d69b3b5d90eaaf4fb0bf96e672a5674ea819182c69b` | Standard field masks, W1C exclusions, MSI/MSI-X/PM/PCIe/ACS/LTR/HT layouts |

Sources are available under
`https://github.com/torvalds/linux/tree/24a19b953e2a` and cached during this work
in `/tmp/deck-input-reference/`. Linux's generic restore does not replay opaque
vendor or physical-layer maintenance state; this adapter requires the observed
AMD VSEC identification payload to remain identical instead of inventing
vendor writes. Active unsupported address-translation state fails preflight.

QEMU acceptance uses the emulated EDU device and exact Q35 models only.
`hw/pci-host/q35.c`, `hw/display/vga-pci.c`, `hw/isa/lpc_ich9.c` and
`hw/i2c/smbus_ich9.c` describe the fixture's fixed platform functions.
AHCI stop-command/stop-FIS ordering follows Linux `drivers/ata/libahci.c`.
No native Deck device is matched by the fixture's Q35-only IDs.

Enumeration skips BAR probing only for AMD1022:790e, revision51, class060100.
AMD PPR55772-A1 Rev3.08, D14F3x000/008/010 (printed436-437), identifies that
function and its write-only internal IOAPIC base at0x10, which reads zero.
The standard all-ones/read/restore BAR probe would alter this hidden base.
Primary source: <https://docs.amd.com/v/u/en-US/55772-A1-PUB_3.08>;
PDF SHA256 `ecff8afbc22a3f7f5244c319b02e3f88f3e9067f716b038389c7bcd51e810175`.
The document describes Family17h Model20h rather than VanGogh, but its LPC
device ID, revision and class exactly match the captured Deck function.
The exception changes no DMA ownership, command-BME or power preflight rule.
Source and identity evidence: `results/deck-20261104/lpc-dma-reference/`.

Deck capability inventory was read from the private capture
`results/deck-20261104/boot70/steamos-pci-and-recovery.txt`. It is a SteamOS
oracle, not evidence of native firmware BME state or successful S3 recovery.
