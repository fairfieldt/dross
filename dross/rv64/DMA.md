# Trusted physical DMA on FU740

Native call 104, `DMA_BUFFER`, is separate from IOMMU domains. It requires
WRITE on the explicit `PhysicalDma` resource. The FU740 bootstrap grants this
resource only for a validated PCIe host marked `dma-coherent`, with absent or
empty `dma-ranges` (identity bus addressing). The recognized FU740 GEM controller now receives a separate `resource/gem-dma`
attestation, unless its node or ancestors explicitly declare `dma-noncoherent`.
The manual identifies GEMGXL as master11 of the inclusive L2 coherence hub;
Linux RISC-V selects ARCH_DMA_DEFAULT_COHERENT and OF device setup uses that
default when no contrary property exists. This is a platform-specific inference
from hardware topology and the upstream operating-system contract, to be
checked with physical DMA acceptance. It is not inferred from the PCIe flag.
QEMU virt's `pci-host-ecam-generic` host gets the same grant under the same conditions. Other platforms receive no grant.
`DMA_DOMAIN_CREATE` continues to fail when no IOMMU backend exists.

ALLOCATE returns a non-executable memory handle and physical/bus address.
Backing is zeroed, contiguous, page aligned, below 4 GiB, charged to the caller's
memory budget and mapped through the normal cached RAM path. Sizes must be
positive multiples of 4 KiB, at most 16 MiB. Kernel pins are bounded to 64 MiB
and 4,096 buffers in total. Allocation and publication failures roll back the
pin and memory charge, including invalid physical-address output pointers.

The kernel retains a strong reference after successful publication. Closing
handles, unmapping, or killing a driver cannot recycle pages still reachable
by a bus master. RECLAIM requires WRITE on both the resource and memory handle.
The trusted caller must stop the controller and disable bus mastering before
reclaiming. Reclamation removes the DMA pin; ordinary mappings and handles
continue to retain the memory. Duplicate reclamation returns NotFound.

A driver broker should retain memory handles so it can quiesce and reclaim a
failed driver. If all handles are lost, the backing remains quarantined until
reboot. This is bounded leakage rather than unsafe physical-page reuse.
There is no hardware protection against a trusted bus master accessing other
RAM, and no claim of per-device DMA isolation. A volatile access or I/O fence
alone does not establish cache coherence or controller quiescence.

## Acceptance

Kernel audit checks cover invalid sizes, unpublished rollback, backing survival
without owner references, explicit/double reclamation, quota exhaustion and
return to the original account charge. Both four-hart QEMU native suites pass.
The desktop image also checks reduced-rights derivation, wrong resource kind,
ordinary-memory rejection, allocation alignment, zero initialization, denied
executable mappings, and failed copyout rollback on the physical Unmatched.

`results/rv64/cedar-20261105/native-dma-desktop-2.log` records the physical DMA
checks and native desktop readiness; `desktop-pre-usb-stop.log` records clean
child/account reclamation and successful halt. QEMU evidence is
`dma-final-{virt,sifive}.log` and `resource-rights-{virt,sifive}.log`.
The x86 kernel cross-check and SMP2 audit boot passed (`dma-x86-*` logs).
These checks establish CPU-side API behavior; controller DMA needs separate
acceptance before USB device operation is claimed.

FU740 coherence reference: SiFive FU740-C000 manual v1p2, section 24.1,
[official manual](https://sifive.cdn.prismic.io/sifive/18febb04-50b6-4880-9bf3-631e40daa809_fu740-c000-manual-v1p2.pdf).

GEM coherence references: FU740 manual sections1.5/14 and Table72;
[Linux RISC-V Kconfig](https://raw.githubusercontent.com/torvalds/linux/v6.12/arch/riscv/Kconfig),
[OF DMA coherence](https://raw.githubusercontent.com/torvalds/linux/v6.12/drivers/of/address.c).
