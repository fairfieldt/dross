# PCI power references

The Rust helper is a native adapter, with Linux's PCI save/restore ordering
as its primary reference. No Linux C translation unit is compiled here.
Baseline: Linux 7.3-rc7 commit `24a19b953e2a`.

| Primary source | SHA256 | Used for |
|---|---|---|
| `drivers/pci/pci.c` | `2f6da9a32c065e36bc882133ff675f7f990ac0c8d29302e3849f6ddb4677b518` | D0 transition, bridge/header restore, BAR-before-command ordering, PCIe control words |
| `drivers/pci/pcie/aspm.c` | `a8c25f8486374d57ad02cf65e9277253055f9541b611e9e39aa04184724681a8` | Paired parent/child L1SS timing and ASPM ordering |
| `drivers/pci/pci-driver.c` | `1b5170c27336a6e122433645bac430181e8c3c76db4c67c2e7d33ecb2c083d7e` | `pci_pm_suspend_noirq()` saves PCI state for functions without a bound PM driver too |
| `drivers/pci/vc.c` | `276d10db7d23d3981d22262c472aaaa50b808d30b8802506b89807ba6e6583b2` | VC0 is hardwired enabled; additional VCs and arbitration need separate save/restore/negotiation machinery |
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

The inactive link-companion snapshot follows those two separate Linux rules:
`pci_pm_suspend_noirq()` calls `pci_save_state()` even when no driver PM
callbacks exist, and `pci_save_aspm_l1ss_state()` saves both physical link
ends from the endpoint. `pci_restore_aspm_l1ss_state()` restores them as a
pair. Driver ownership is not a prerequisite for retaining configuration,
but absence of a driver is never evidence that DMA stopped. This adapter
therefore additionally requires BME off, inactive interrupts/transactions,
no retained owner/domain/IRQ and a stable, fully validated standard snapshot.
It does not infer any DMA ownership from PCI class or bypass an active BME.
Pinned source copies, source hashes, the corrected boot93 camera diagnosis
and candidate validation are in `results/deck-20261104/pci-link-companion-1/`.

The exact O2Micro1217:8621/rev01 default VC0 support is deliberately narrower
than Linux's general `pci_vc_do_save_buffer()`: the captured capability has
zero extended/low-priority VC counts, no arbitration tables, default fixed
controls, VC0 enabled with ID0/all traffic classes, and zero pending status.
Linux documents VC0's hardwired enable and excludes VC0 from the additional
VC enable loop. This adapter requires those exact default fields unchanged
at capture, restore and thaw, and makes no VC register writes. Any alternate
topology, channel count, arbitration or negotiation state remains unsupported.
The captured4096-byte regression oracle SHA256 is
`3bcf550dd0399c25c26aca7c8de7f40a079581ca0af68f57c96af9c27278d6a1`;
its source is the boot70 capture named above, not a claim of native acceptance.
The reconciled boot95 diagnosis, Linux VC source and combined hardening
evidence are in `results/deck-20261104/pci-link-companion-2/`.

The combined source, rebuilt as ABI59 PCID `055f0235…`, passed native110
Freeze/Restore/Thaw through actual kernel ENTER with a no-final-sleep-write
callback. Full checked restoration, retained Vulkan pixels, postgraph window
checks and exact Ethernet passed; actual S3 and firmware-reset PCI state were
not exercised. Evidence is `results/deck-20261104/boot110/`. This later native
acceptance does not broaden the exact captured default-VC0 or inactive-link
companion admission rules above.
