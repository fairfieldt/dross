# ufsd

UFS storage driver for the OnePlus 6T port: UFSHCI, UTP transfer requests, the SCSI commands a block device needs, and the
block protocol of [fsd](../fsd/README.md), from one named GPT partition and nothing else. **It has never run on a phone.**
What it has run on is QEMU's PCI model, an independent implementation of the interface, but no PHY or silicon. Build:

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
writes in cache lines of its own. `native.rs`'s `Buffer` is the seam for the real backend: today it is for x86's coherent DMA.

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
