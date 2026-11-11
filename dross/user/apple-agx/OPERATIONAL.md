# G14/13.5 startup and privileged-operation audit

This is a source-based implementation contract for the trusted native owner. It adds no live operation. The relevant path is Aurora's legacy `UatFirmware::Handoff`, selected for T8112/G14G, not the later `PublishedRoots`, adopted-M3/M4 or no-peer protocols. A pre-ASC snapshot showing zero TTBAT, root tables and handoff does not describe their state after ASC starts.

## Startup order

Aurora's [driver probe](https://github.com/aurora-silicon/linux/blob/fc0a069587a6588426d9d9a87b6ad45389ef629d/drivers/gpu/drm/asahi/driver.rs#L299) starts the coprocessor CPU before constructing UAT, explicitly so the handoff can initialize. [Resources::start_cpu](https://github.com/aurora-silicon/linux/blob/fc0a069587a6588426d9d9a87b6ad45389ef629d/drivers/gpu/drm/asahi/regs.rs#L327) sets the ASC CPU-run field. Pinned m1n1 `hw/asc.py` independently identifies that field as bit 4 of the register at ASC offset `0x44`. This is a capability-authorized device action; it is separate from later RTKit boot/endpoint negotiation.

The native sequence should be:

1. Validate chip/ABI and all reserved ranges, prepare owned backing and calibration copies, and obtain exclusive GPU authority. Keep all bootstrap allocations pinned. A prior live or failed GPU session needs a validated stop/reset before its resources can be reclaimed.
2. Establish the power/resource prerequisites and start ASC through the device authority. The source's G14 `init_mmio` is currently empty; that does not authorize guessing additional register writes. Record CPU status and the post-start root/handoff state.
3. Perform the AP side of [Handoff::init](https://github.com/aurora-silicon/linux/blob/fc0a069587a6588426d9d9a87b6ad45389ef629d/drivers/gpu/drm/asahi/mmu.rs#L2293): AP magic `0x4b1d000000000002`, current-slot 0, `unk2` 0 and `unk3` 0, followed by a full barrier. Wait for the identical firmware magic, coordinating with the firmware lock. Bound both lock acquisition and the readiness wait.
4. Snapshot and validate the now-live upper root and all inherited table links before adoption. Use an owned zero lower root. Under the handoff lock, publish context 0 as lower-root plus inherited upper-root; initialize other TTBAT pairs only within the fresh, exclusively owned session. [Uat::new](https://github.com/aurora-silicon/linux/blob/fc0a069587a6588426d9d9a87b6ad45389ef629d/drivers/gpu/drm/asahi/mmu.rs#L4183) writes those pairs and invalidates the other 63 pairs. The native path must not treat an arbitrary existing live context as disposable.
5. Construct the checked bootstrap graph, map owned objects in the driver window and populate all channel/runtime pointers. Finish table/data publication and a privileged outer-shareable TLB synchronization before passing pointers to firmware. If an existing table entry is populated unexpectedly, stop; address-range membership alone is not an ownership grant.
6. Follow [Gpu::init](https://github.com/aurora-silicon/linux/blob/fc0a069587a6588426d9d9a87b6ad45389ef629d/drivers/gpu/drm/asahi/gpu.rs#L1409): place the DeviceControl Initialize message in its ring, boot RTKit, start endpoints `0x20` and `0x21`, send initdata on `0x20`, ring DeviceControl doorbell `0x11` on `0x21`, then kick firmware with doorbell `0x10`. Pinned Python additionally sends UpdateIdleTS after Initialize; the passive library supplies that packet without claiming it is a readiness acknowledgement.

Aurora's initialization function returns after sending this graph; that return is not proof of a successful workload. Native acceptance must require bounded firmware/channel progress, valid consumer indices and a concrete completed operation. The first hardware milestone should keep the graph pinned until a validated stop/reset, even on initialization failure.

## Inherited tables and application roots

For T8112, the geometry is IAS 39 bits per root and OAS 40 bits. The inherited upper root comes from the first page of `uat-pagetables`. Aurora's [Vm::new](https://github.com/aurora-silicon/linux/blob/fc0a069587a6588426d9d9a87b6ad45389ef629d/drivers/gpu/drm/asahi/mmu.rs#L2420) borrows it through [UatPageTable::new_with_ttb](https://github.com/aurora-silicon/linux/blob/fc0a069587a6588426d9d9a87b6ad45389ef629d/drivers/gpu/drm/asahi/pgtable.rs#L506), which does not clear it. The driver-managed range is L1 index 2: canonical `0xffffffa000000000..0xffffffb000000000`, a 64 GiB window.

The resulting native preservation rule is an inference from that restricted range and borrowed-root implementation: retain L1 entries 0 and 1, retain any existing index-2 table link and mappings not allocated by this owner, and initially leave entries 3 through 7 unchanged too. The G14 code does not blanket-clear the inherited root. Validate every followed physical table pointer against known reserved/owned memory; a firmware pointer outside the currently granted reservation requires resolving its boot/ADT reservation before walking or mapping it. Never turn a table pointer into fresh memory authority.

The similarly named [adopt_firmware_root_entries](https://github.com/aurora-silicon/linux/blob/fc0a069587a6588426d9d9a87b6ad45389ef629d/drivers/gpu/drm/asahi/mmu.rs#L3999) describes the newer `PublishedRoots` path and clears entries starting at index 3. It is not the G14 initialization recipe. Python's `UAT.init()` comment says its third root entry survives, but the actual memset starts at byte `0x10` and would clear it. Neither cleanup operation should be copied into this native path.

Aurora's [G14 manager](https://github.com/aurora-silicon/linux/blob/fc0a069587a6588426d9d9a87b6ad45389ef629d/drivers/gpu/drm/asahi/gpu.rs#L765) sets `map_kernel_to_user = false`. Its [binding path](https://github.com/aurora-silicon/linux/blob/fc0a069587a6588426d9d9a87b6ad45389ef629d/drivers/gpu/drm/asahi/mmu.rs#L3730) uses TTBAT slots 1–63 for user VMs, lower-root ASID equal to the slot and upper word zero. This differs from Python `bind_context`, which shares its upper root with every context. The separate execution-context allocator reserving IDs 0–4 and 63 explicitly rejects `Handoff` firmware; that reservation policy must not be applied to this M2 VM-slot allocator.

## Publication, cache maintenance and TLBs

There are three separate mechanisms: CPU cache visibility, GPU/ASC translations, and cached private data inside firmware. CPU cache cleaning does not replace TLB invalidation or the firmware's private-cache flush protocol.

Aurora's G14 path selects `UatQuirks::DEFAULT`: `clean_tables = false`, `reserved_tables = false` and `handoff_lock = true`. Its actual live CPU views are:

| Region | G14 source mapping |
| --- | --- |
| Handoff | `make_inner -> map_region(..., true) -> MemFlag::WB` |
| TTBAT | `make_inner -> map_region(..., true) -> MemFlag::WB` |
| Upper root and its RAM children | `with_table -> Page::borrow_phys[_unchecked] -> with_pointer_into_page`, ordinary System RAM access |
| Owner-allocated page tables | Zeroed normal RAM pages, accessed through the same page path |

The [map_region implementation](https://github.com/aurora-silicon/linux/blob/fc0a069587a6588426d9d9a87b6ad45389ef629d/drivers/gpu/drm/asahi/mmu.rs#L3626) selects WB for both named reservations; [with_table](https://github.com/aurora-silicon/linux/blob/fc0a069587a6588426d9d9a87b6ad45389ef629d/drivers/gpu/drm/asahi/pgtable.rs#L202) does not make an NC or Device alias for G14 tables. The separate `ReservedTables::add` path also explicitly uses WB, but its post-boot invalidation policy is for other hardware. WC mappings in adopted/newer-generation paths are not the T8112 contract.

Readonly WB native snapshots therefore match the live source's memory type. Enabling writes must change permissions only, retaining Normal WB/shareable attributes across the kernel's RAM alias, userspace view and other CPU mappings. Do not add a simultaneous NC/Device alias. Current dross AArch64 normal leaves use attribute index 0 and `SHAREABLE = 3 << 8`; this is the appropriate existing RAM class, rather than an MMIO mapping.

The G14 source relies on coherent WB visibility plus atomic/barrier ordering; it does not invalidate every handoff/table line after ASC writes. Explicit PoC cleaning is enabled for other hardware paths. Post-ASC reads need real atomic/volatile accesses and barriers, not compiler-cached snapshots. Do not use blind repeated `DC CIVAC` over a handoff line concurrently dirtied by both peers as a replacement for a coherent mapping: writing back a stale dirty line can corrupt peer fields. If post-start visibility disagrees with this WB contract, stop and resolve mapping/coherency before table mutation. A pre-start zero hash is not evidence of post-start coherence.

[pgtable.rs](https://github.com/aurora-silicon/linux/blob/fc0a069587a6588426d9d9a87b6ad45389ef629d/drivers/gpu/drm/asahi/pgtable.rs#L474) gives a conservative publication rule when explicit cleaning is needed: fully initialize a child page, clean it to PoC, complete that initialization before publishing the parent descriptor, then clean the descriptor and complete maintenance. Even without explicit cleaning, the child-before-parent path issues `DSB SY`. Aligned complete u64 descriptors must be published atomically. A compiler-only fence is insufficient.

The existing native EL0 cache-maintenance permission (`SCTLR_EL1.UCI`) allows the trusted owner to keep `DC CVAC`/`DC CIVAC` and ordinary barriers in userspace for its mapped buffers. Cache-line geometry must come from valid CPU/platform information. Complete EL0 maintenance with its barrier before a thread can migrate; a later syscall barrier on another CPU cannot be used as a substitute for completing earlier maintenance. Cache invalidation must also respect ownership of all bytes sharing a line.

The privileged mechanism is CPU-side outer-shareable TLBI. Aurora [mem.rs](https://github.com/aurora-silicon/linux/blob/fc0a069587a6588426d9d9a87b6ad45389ef629d/drivers/gpu/drm/asahi/mem.rs#L1) explicitly uses these CPU instructions to invalidate GPU translations:

| Scope | Instruction / operand |
| --- | --- |
| All contexts | `TLBI VMALLE1OS` |
| One slot/ASID | `TLBI ASIDE1OS`, `slot << 48` |
| One 16 KiB page | `TLBI VAE1OS`, `(slot << 48) \| ((va >> 12) & 0xffffffffffc)` |

The source also has range TLBI and a CPU-4-KiB-page adjustment marked as a guess. Initial native code does not need that optimization. G14's mapping, unmapping and ASID-rebinding call sites wrap invalidation with `mem::sync()` (`DSB SY`); rebinding specifically invalidates the old slot's ASID before reuse.

A minimal native kernel interface, inferred from those operations, is one GPU-authority-guarded transaction with no arbitrary instruction/register operand: `DSB SY; TLBI VMALLE1OS; DSB SY`, with a final `ISB` permitted as a conservative completion step. This covers initial graph publication and later mapping batches. It also invalidates CPU translations, so it has a performance cost; narrower slot/page operations can come later. Aurora itself notes CPU/GPU ASID collisions and lacks coordinated CPU ASID reservation.

The trusted owner supplies bounded serialization and performs all memory validation/table writes. The kernel checks exclusive GPU authority and executes the fixed privileged operation. Memory barriers and cache cleaning need no new privileged mechanism under the stated EL0 setup; ASC/MMIO controls require device grants, not a general EL1 execution facility. Completion of this syscall is not firmware cache-flush completion or a GPU fence.

## Later unmap and failure handling

The required sequence described in [KernelMapping::drop](https://github.com/aurora-silicon/linux/blob/fc0a069587a6588426d9d9a87b6ad45389ef629d/drivers/gpu/drm/asahi/mmu.rs#L1879) for firmware-cached private memory is: reprotect as shared/uncached, invalidate translations, serialize the relevant flush slot, arm its address/size/state, issue FWCtl, wait for ring consumption and handoff state 2, then remove the mapping and invalidate translations again before backing reuse. Kernel mappings use flush slot 64. Application mappings also require stable ownership of the current context slot. Uncached mappings still need ordered PTE removal and TLBI.

Native code must account for these source limitations:

- `Handoff::wait_for_firmware` has a nominal one-second wait, but `Handoff::lock` itself has unbounded loops. The TX ring-full path also waits without a deadline. Bound each layer with the same operation budget.
- `remap_uncached_and_flush` currently calls `reprot_pages` plus a barrier without an explicit TLBI before the flush request, despite the documented sequence requiring it. `reprot_pages` does not perform TLBI. Resolve and validate this ordering in native teardown rather than copying that omission.
- Flush errors are logged in the reference and `end_flush` still resets the state. Native failure must retain uncertain mappings/backing and require a validated recovery/stop path, rather than report successful reclamation.
- The reference documents a race between checking a user slot and sending its flush. Hold the native slot lease/identity across the entire operation and validate all firmware-produced ring indices before using them.

The passive FWCtl packet encoder bounds page counts to 16 bits. Full native cache-flush, context reuse and teardown remain unimplemented and require hardware acceptance beyond the offline wire tests.

## Source record

All links above are pinned to Aurora `fc0a069587a6588426d9d9a87b6ad45389ef629d`. Additional audit sources beyond [BOOTSTRAP.md](BOOTSTRAP.md) have these SHA-256 values:

| Aurora source | SHA-256 |
| --- | --- |
| `mmu.rs` | `855e0ecf68ee70e37c19421726a490428202684d5b7915566a6912fe2f84dbc3` |
| `mem.rs` | `7aa32f9eaffbf4aa17cd3bb09461a176ee7967607b1087ef2b6b2a95bd4236dd` |
| `pgtable.rs` | `7a9f11b8e64e3da1545d440c8f2b18c1506c5b984c51f0bd76ac4fa82bdf09a6` |
| `driver.rs` | `a4a0ca9aaa56e2421a741f0c0ec735b7728c4c8ff38d7c37e5ca1273b32266c0` |
| `regs.rs` | `b3a46523c9dbd22e4790f007b92e71ace858dd6506c6e1e083c6cab97dfa859c` |

The corroborating pinned m1n1 `proxyclient/m1n1/hw/asc.py` SHA-256 is `33ea96d4032ed299178040efd8a8813351075b34d0b451499ac816d8c3715695`.

Commands, source hashes and offline outputs are archived in `results/apple-m2/20261110-preflight/agx-protocol-bootstrap/`. No hardware operation was performed by this audit.
