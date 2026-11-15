# ufsd

UFS storage driver for the OnePlus 6T port: UFSHCI, UTP transfer requests, the SCSI commands a block device needs, and the
block protocol of [fsd](../fsd/README.md), from one named GPT partition and nothing else.
The OnePlus6 SDM845 port has physically qualified power/safe-stop ownership, private Apps-SMMU DMA,
LUN0 identification, READ10 of both GPT copies and read-only ext4 mounting through fsd.
The three-process service read 4096 bytes of system/build.prop (CRC d4ed9429); native writes remain unqualified.
Evidence: results/oneplus-6/port-20261111/storage/ufs-{gpt1-independent-review,files1-physical-status}.json.
The PCI reset path is tested against QEMU's independent UFS model. Build:

```
cargo test --manifest-path dross/Cargo.toml -p ufsd --lib --target aarch64-apple-darwin
cargo build --manifest-path dross/Cargo.toml --release --target x86_64-unknown-none -p ufsd --features native --bins
user/ufsd/tests/qemu-test.sh    # from dross, on a machine with KVM
```

Bootstrap values and handles:

| Name | Meaning |
| --- | --- |
| `@pci` | Connection to pcid; init gives one to each `native` line |
| `@block` | The block channel for fsd |
| `lun` | Logical unit, 0-31. Required |
| `partition` | Exact GPT name of the partition to serve. Required |
| `block-start`, `block-count` | Optional, together: this range of the logical unit's blocks instead of the whole partition. Must lie inside it |
| `writable` | `1` to allow writes. Read-only otherwise, as Phase 6 starts |

```
channel disk
mount root /disk
native ufsd @disk=block %lun=0 %partition=userdata %writable=1
native fsd @disk=block @root=service %writable=1
```

## The phones' storage service

On the OnePlus 6 and 6T, ufsd is the one owner of UFS: an init `service` line with `@storage-admin` (src/phone.rs, on
`service.rs`). It takes the UFS lease and installs the Apps/UFS domain before anything else (dwc3d's USB bank goes
beside that domain), then registers on the broker:

| Name | Protocol | What |
| --- | --- | --- |
| `block/userdata` | block | LUN 0's `userdata` partition whole, read-write, for fsd (`UserdataDisk`) |
| `block/modem` | block | `modem_<active slot>` on LUN 4, read-only (`ModemFirmware`), for phone-modemd; its `NV_IMAGES` request (5) answers with LUN 5's NV snapshot as four images (modemst1, modemst2, fsg, fsc), captured on the controller lent for it |
| `storage/survey` | survey | every LUN's GPT as text (`gpt_survey.rs`), read-only |

and marks the boot slot successful once init sends `good` on `@bootgood` (`slot_update.rs`, the only GPT writer: the
one attribute bit of `boot_<slot>` on LUN 4, backup copy first, read back). One probe is attached at a time, each with
its own fence; switching flushes the disk and stops its list first. The block protocol adds GENERATION (4): the run's
generation, so fsd tells a new run from the last.

On init's stop the disk is flushed, the transfer and task lists stopped and both doorbells clear; requests then get
ESTALE and the process exits with no handoff. The next run takes the lease and the domain again: the kernel gives the
domain to the next UFS lease holder only after reading the controller in that state, and removes every mapping of the
run before (DRIVER-RESTART.md). fsd, whose channel closes, connects again through its view, maps the new window and
remounts; phone-modemd's client (`client.rs`) connects again if a read meets a restart.

Host tests: `service_tests.rs`, on a fake shaped as the 6T's LUN 0 and LUN 4: the two views take turns inside their
fences, a disk is flushed before LUN 4 is touched and when its client goes, a client connecting again gets the window
and the same disk, a stop leaves the controller idle and answers ESTALE, a new run reads what the last wrote under a
new generation, the slot is marked with the disk flushed first (and its refusals write nothing), the survey writes
nothing, and a hung request breaks the owner so that nothing more is sent.

## What keeps firmware out of reach

A wrong write can destroy `persist` or boot firmware, and they sit behind the same controller. So `safety.rs` is stricter than
anything else here, and refuses rather than falling back:

- There is no default. Without `lun` and `partition` it doesn't start, and a whole logical unit can't be asked for.
- Well known logical units (RPMB, boot, device) can't be named. A logical unit the device doesn't report, disabled, or marked
  as a boot LUN in its unit descriptor is refused before anything is read from it.
- The GPT must be sound in both copies, which must agree and sit where they say, with no entries overlapping or out of bounds.
  The device's two statements of size, READ CAPACITY and the unit descriptor, must agree.
- A logical unit whose GPT names boot firmware or modem state (`xbl*`, `abl`, `tz`, `hyp`, `aop`, `modemst*`, `fsg`, ...) is
  refused whatever was asked for. `persist` and others may share a logical unit with `userdata`, but are never served.
- Only a partition named exactly `userdata` can be written, and only with `writable`.
- The client's window starts zeroed, so nothing read while choosing goes with it.

From then on two independent checks stand before every command. `Disk` checks a request against its view. Then the gate in
`ufs.rs`, immediately before the doorbell, reads the block range back out of the CDB itself and compares it with a fence that
can be set once. It also admits only the eight SCSI commands the driver sends, with exactly the bytes it sends. Raw reads and
writes aren't public. The only query that changes anything is setting `fDeviceInit`: no attribute or descriptor is ever
written. Names come from LineageOS's firmware list and ABL's critical partitions, and need checking against a real table.

## Everything else

`ufs.rs` uses one transfer slot, since the block protocol serves one request at a time, and polls with a deadline on every
wait. Interrupts stay masked. A SCSI command that doesn't finish, an overall status or interrupt bit saying the controller or
device failed fatally, or a link error needing reinitialization mark the driver poisoned, as `virtiod`'s disk does: DMA
ownership is unknown, so nothing more is sent, READ, WRITE and FLUSH return EIO, and only stopping the controller makes the
memory safe to give back. Other failures fail their own request. A NOP or query that doesn't finish, having no data, can be
taken back with UTRLCLR and retried; if it can't, that poisons too. CHECK CONDITION reports the response's sense data, or
asks with REQUEST SENSE if there is none. FLUSH is SYNCHRONIZE CACHE (10) with IMMED clear, and its failure is an error.

All DMA goes through `DmaMemory`, with a flush or invalidate for each direction of each structure, and whatever the device
writes in cache lines of its own. On x86 `native.rs` uses coherent DMA fences. On AArch64 the same buffer calls the kernel's
privileged DMA cache-sync API, rounding to 128-byte units. The single active UTRD, command, response, PRDT and small-data areas
are isolated at those boundaries; no dirty neighboring live structure is discarded. Synchronization failure aborts rather
than publishing an unsynchronized request. This new native backend has compiled, but has not yet performed phone disk I/O.

## OnePlus 6 native hookup

Android inventory on 2026-11-11 confirmed an A6003 (`enchilada`) with six ordinary LUNs. `userdata` is `sda17` on LUN0;
`persist` shares LUN0. Boot firmware is on LUNs1/2/4, and modem state on LUN5. The existing safety policy fits this layout
without weakening any refusal. Sysfs sizes/model were denied to rootless ADB; no capacity or device-model acceptance is claimed.
Evidence: `results/oneplus-6/port-20261111/inventory/storage.log`.

On AArch64, a powered `resource/ufs-mmio` selects inherited SDM845 takeover in the normal `ufsd` binary. It additionally
requires a per-stream `resource/ufs-dma`, `ufs-dma-group` and `ufs-dma-granule=4096`, which create a real platform IOMMU domain.
Neither a raw physical DMA fallback nor a bootstrap boolean can satisfy those capabilities. The platform owner must hold
rails, clocks and interconnect votes before forwarding powered MMIO. Inspecting idle handoff precedes changing firmware's
DMA translation. A controller that cannot be inherited is refused; it does not fall back to resetting the PHY.

The host grant covers standard MMIO `0x01d84000+0x2500` (page mapping `+0x3000`) and never the separate ICE region.
`ufsd-sdm845-check` supports two qualification stages: with only powered MMIO it logs CAP/version/Qualcomm registers and
handoff state without writing a register; with a valid DMA grant it takes over the idle controller, opens read-only LUN0
`userdata` through full descriptor/capacity/GPT fencing, compares two reads of its first block, then stops. It issues no
storage write commands. The test is bounded by existing command deadlines and an outer owner timeout.

`user/qcom-platform` provides the cold-control inventory and source-derived power owner. It forwards its private cold UFS
grant only after acknowledged RPMh requests and GCC/GDSC ownership succeed. The power transition itself remains unverified
on hardware until separately recorded. Build and host tests are not UFS silicon acceptance.

`qcom.rs` is the SDM845 layer: vendor registers, the QMP PHY tables, clocks, rails and resets behind a `Soc` trait. **It is
unproven: only its order is tested, against a recording fake.** Its tables match Linux 7.0-rc6 and U-Boot, by a comparison of
every entry. Handoff is open, so both ways are written and neither is an option: `Sdm845::vote` is needed in any case, since
touching a register with its clock off can reset the phone, then either `Ufs::inherit`, which touches no reset, PHY or
attribute, or `Sdm845::prepare_full` and `Ufs::bring_up`. `Handoff` is what to read to choose.

Left out, with no use yet: more than one slot, interrupts, task management, hibernate, power down with START STOP UNIT,
hardware clock gating, ICE, and Linux's per-vendor device quirks. The driver polls with `yield`, and no throughput has been
measured on anything.

## Validation

On 2026-11-06. The logs, tested source and commands are in `results/oneplus-6t/ufs/`, outside this branch.

`cargo test -p ufsd --lib` runs 136 tests on a fake controller in `fake.rs`: every wait's bound, each kind of injected failure
(overall status, check conditions with and without sense, a request that never completes, UIC errors, fatal interrupt bits),
the refusals above, and 4000 random and hostile protocol requests with every byte outside the view compared afterwards. Its
memory is `SplitView` with dirty lines that can land at any moment, so a missing sync of any structure in either direction
shows as stale data, and tests prove that by taking each away. 69 deliberate breakages of the safety, sync and poison code
each make a test fail. The fake is one reading of the specification, so this shows little about the specification.

`tests/qemu-test.sh` is the cross-check, on QEMU 10.0.13 under KVM with `-device ufs`, whose model and SCSI disk the driver's
author didn't write. Through `pcid` and an IOMMU, four logical units with a phone's layout of partition names:

- `fsd` reads and writes ext4 over two boots: BusyBox and `fswrite-test` from `linux/disk-write-test.sh`, and e2fsck finds
  nothing to repair after replaying the journal on a copy.
- A power cut over `linux/rwfs/nbddisk.py`, which loses what wasn't flushed, at the end of a workload and in the middle of one:
  what was reported durable survives, and e2fsck has nothing to repair. In the recorded run nothing was pending at either cut,
  so this shows FLUSH reaches the disk rather than how a lost write is survived. With FLUSH replaced by a no-op, the test fails.
- `block-boundary-test` between `fsd` and the driver gets EINVAL for out-of-range requests.
- All 12 configurations that must not start exit 1, including `xbl_a`, `abl_a`, `modemst1` and `persist`.
- Taking over the running controller with `Ufs::inherit` reads the same bytes.
- SHA-256 of everything outside `userdata` on all four logical units is unchanged after every boot, and a read-only boot
  changes no byte anywhere.

QEMU logs only `Register offset 0x80 is not yet supported`, for UTMRLRSR, whose list the driver never uses.

## What this doesn't show

QEMU's model has no PHY, no gear switching and no attributes: every DME_GET and DME_SET fails there, so that code has met only
the fake. It has no boot LUN flag either, so that refusal has too. Its caches can't go wrong, whatever the fake catches, and it
latches status with interrupts masked, as UFSHCI says a controller does, where U-Boot leaves them enabled while polling.
Phases 3 and 6 have the rest: which partitions share a logical unit, whether a phone's backup GPT sits at the end (if not, this
refuses), and whether READ CAPACITY and the unit descriptor agree. Then link startup, real timing, the device's reset, and
everything in `qcom.rs`.

## Finite OnePlus6 SCSI qualification

`ufsd-sdm845-scsi-check` is a separate finite probe for the observed A6003 controller. It acquires the real kernel power/list-stop lease, then requests the existing scoped SMMU domain. Foreign overlapping SMRs, unknown translating contexts/ASIDs, unsupported geometry and active engines still refuse; there is no physical DMA fallback.

The probe allocates one 8 KiB control buffer, with independently owned 128-byte cache regions and privileged PoC maintenance. It issues NOP, read-only fDeviceInit/Unit0 queries, bounded TEST UNIT READY, INQUIRY and READ CAPACITY(10). REQUEST SENSE is allowed only for missing inline sense. Unit0 must be enabled and nonboot, and its descriptor geometry must match READ CAPACITY. No block read/write, REPORT LUNS, other LUN, flag/descriptor/calibration write or READ CAPACITY(16) fallback is available.

It programs only its owned stopped list addresses, masks interrupts, starts the transfer list and rings slot0. The task engine remains stopped. It never writes HCE, UIC, IS or UTRLCLR, and never reads UIC error-history registers. Requests have 500 ms deadlines and an independent poll limit; the entire probe has a 4 s deadline. Unknown DMA completion permanently poisons the probe and retains its process/handles until the independently armed finite boot watchdog resets the phone. A successful result requires its transfer list stopped again, task list0 and both doorbells0 before exit.

Build with `cargo build --release --target aarch64-unknown-none -p ufsd --features native --bin ufsd-sdm845-scsi-check`. It needs `resource/qcom-ufs-power`, `resource/qcom-ufs-regs`, `resource/qcom-ufs-dma`, and the exact dynamic `qcom-ufs-dma-group`/4096-byte `qcom-ufs-dma-granule` values. Copy the group value from kernel bootstrap rather than inventing a stream/context number. The kernel owns the fault IRQ; this polled probe needs no user IRQ grant or raw SMMU registers.

Primary evidence is `results/oneplus-6/port-20261111/storage/ufs-scsi-probe-manifest.json`, `ufs-scsi-scope-audit.json` and `scsi-probe-tests-2.log`. The host suite passes 149 tests, including exact command scope, boot-unit refusal, cache visibility, geometry mismatch, terminal timeout and no reset/clear/error-history access. Native AArch64 compilation passes. These checks establish no physical DMA acceptance; root controls the hardware test and keeps the accepted finite boot recovery enabled.

## Finite SDM845 read-only service

`ufsd-sdm845-ro` uses the qualified inherited transport, not the PCI reset path.
It requires the actual kernel power/stop lease and scoped SMMU capability. It
selects exactly one fresh-GPT-validated `system_a`, `system_b`, `odm_a` or `odm_b`
view. Its ordinary64KiB client window contains no DMA descriptors. Reads use
one-block READ10 completions and CPU copies; WRITE returns EROFS and read-only
FLUSH does nothing. Existing `safety.rs` writable policy is unchanged.

This is a finite bring-up service:500ms per command,4s transport lifetime, under
an independently accepted whole-boot reset guard. Unknown completion retains
ownership until reset. No HCE/PHY reset, IS acknowledgment, UTRLCLR, timeout retry,
SYNCHRONIZE CACHE or journal replay is used. Persistent service needs a separately
qualified lifetime/recovery owner; this smoke test does not establish one.

`ufsd-sdm845-ro-check` takes the same resources and `%partition=system_a`; it
checks the existing block protocol's INFO/READ/EROFS behavior and inventories the
ext4 superblock. That inventory is not an fsd mount. The physical three-process
cohort also qualified this service with fsd's default read-only mount:

```
channel disk
channel files
native ufsd-sdm845-ro @disk=block RESOURCE_GRANTS %lun=0 %partition=system_a
native fsd @disk=block @files=files
native-check ufsd-sdm845-file-check 0 @files=files
```

Replace `RESOURCE_GRANTS` with the exact power/MMIO/SMMU capabilities and group
values from `ufsd-sdm845-gpt-check.conf`. No writable flag is accepted. The file
checker requests only READ of `system/build.prop` or `build.prop`, reports its
size/read CRC and never creates, writes, syncs or replays anything. Unsupported
ext4 features or a dirty journal must be refused by fsd, preserving Android/ADB.
The captured LUN0 GPT fully allocates usable blocks; no scratch area is selected.

### Fixed modem-LUN metadata qualifier

`ufsd-sdm845-nv-inventory` uses a separate `NvInventory` wrapper fixed to LUN5,
identified by Android sysfs under UFS1d84000. It queries Unit5, refuses disabled
or boot units before SCSI commands, matches INQUIRY/READ CAPACITY to the unit
geometry, and reads only both GPT headers/entry arrays. The copied report keeps
raw disk/type/unique GUID bytes, attributes, partition names and extents. There
is no NV payload read, public block interface, arbitrary LUN argument or media
write. Ordinary `Probe`/`PhoneDisk` remain LUN0 and system/odm only.

The existing private8KiB DMA, scoped SMMU/power owner,500ms command/4s whole
probe bounds and known-stop requirement apply unchanged. Unknown completion
retains ownership until the independent finite boot reset. Host tests check
exact Unit5/CDB/metadata-LBA scope, boot refusal, GPT CRC refusal, no writes and
terminal timeout; the existing LUN0 suite remains required. These CPU tests do
not establish the phone's actual LUN5 geometry or authorize NV backing.

The test device model now echoes the SCSI request LUN in the response header,
matching QEMU's `ufs_build_upiu_header`; its prior all-zero response only modeled
LUN0. Source: https://raw.githubusercontent.com/qemu/qemu/master/hw/ufs/ufs.c.
Test commands, source/artifact hashes and physical results are recorded under
`results/oneplus-6/port-20261111/wifi/nv-lun5-*` in the primary checkout.
