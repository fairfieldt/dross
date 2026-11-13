# Inactive OS storage proposal

LUN0 has no unallocated usable range and no cache partition. Actual Android
mounts use `op2`, `userdata`, and `persist`; OEM `reserve1/2` names do not prove
disposability. None is selected. Fresh Android reports slot `_b`. Exact
bootloader success/bootability flags and candidate GUID inventory remain root
review prerequisites before writes.

The preferred candidate is inactive `odm_a`, GPT entry15, `/dev/block/sda15`,
LUN0 blocks1550144..1575743 inclusive,4096 bytes/block,100MiB. The proposed
first filesystem view is only its first2048 blocks (8MiB), ending1552191
inclusive. The alternatives are `system_a`, entry13,85824..817983 (2,998,927,360
bytes), and the rest of `odm_a` if actual filesystem capacity later requires it.
Neither is assumed free: this deliberately sacrifices part of the inactive OS.
There is no promise slot `_a` will boot afterward. Preserve active `_b`, all
other LUNs, GPT, firmware/NV, boot-control metadata and userdata. OTA or switching
slots can overwrite this proposed Dross store; it is not a permanent partition
scheme. No boot flags or active slot are changed by the proposed block driver.

## Exact metadata first

`ufsd-sdm845-os-inventory` (`osmeta` module alias) uses the already qualified
Unit0/READ CAPACITY and both-copy GPT parser. It returns only the disk GUID,
validated header/table CRCs, and exact `system_a`/`odm_a` entry index, bounds,
type/unique GUIDs and attributes. It reads no partition payload and exposes no
new LUN selector or writable path. Header CRCs are copied from the same buffers
already read by the existing parser; failed copies cannot publish stale cache.
`NvSnapshot` and ordinary `PhoneDisk` remain unchanged. No GUID values are
invented: the current archived GPT output omitted them.

## Separate write fence

After root reviews that actual identity, a separate consuming `ScratchDisk`
type can install a one-time fixed LUN0/odm_a/8MiB fence, matching exact capacity,
disk/type/unique GUID, entry index/name/bounds/attributes and both-copy table
CRC. It accepts no caller-selected LUN/partition/range/writable flag. Ordinary
`PhoneDisk` continues returning EROFS for WRITE and no-op FLUSH. Legacy `Disk`
and the modem snapshot/seal path retain their existing policies.

The new transport must explicitly support ToDevice payload ownership. Existing
`Probe::transact` assumes FromDevice and clears/invalidates its small DMA area;
passing a WRITE CDB through it would be wrong. Use a private one-command gate
for exactly one4KiB WRITE10 within the fence, a cleaned isolated source buffer,
correct UPIU+UTRD direction, response/status checks and known completion. No
FORMAT, UNMAP, firmware commands, query writes, reset or unknown retry. A
bounded SYNCHRONIZE CACHE10 with IMMED clear must complete before reporting
durability; qualify its exact fixed-range CDB independently of the legacy
whole-LUN helper. Do not make FLUSH a no-op on the writable type.

An uncertain WRITE/FLUSH pins DMA and its owners until the independent watchdog
reset. It cannot earn a successful restore, retry, reattach or clean stop. The
existing power120 safe-stop, private Apps-SMMU and finite watchdog remain
mandatory. The fence protects against client requests; it is not a new kernel
security boundary against a malicious driver already holding UFS MMIO/DMA.

## Bounded proof and filesystem

1. Root-approved destructive persistence proof writes one fixed4KiB test block
   at1550144, flushes, and reads back exact bytes. The test block contains a
   fixed version/nonce and deterministic payload. There are no arbitrary media
   operands. This is not called reversible unless its original bytes have an
   actual independent backup. Active `_b` and Android authorization remain out
   of range even if that block is damaged on reset.
2. After authorized Android `_b` returns, a separate read-only native boot
   verifies the entire expected test block. This proves cross-boot persistence;
   same-boot readback alone does not. Preserve current500ms request/4s whole
   limits initially, record actual timing, and stop on uncertainty.
3. Provision a small, reproducible journaled ext4 image into the same approved
   8MiB view, with its profile checked by actual fsd adapter/e2fsck tests first.
   Existing Android `system_a` has compatible40(decimal0x28), no internal
   journal; fsd correctly refuses mounting that existing image writable.
4. A new bounded `ScratchDisk: BlockDevice` uses the existing64KiB ordinary CPU
   window, copies each4KiB write into private isolated DMA, and checks both
   view-relative bounds and the actual CDB immediately before its doorbell.
   INFO/READ/WRITE/FLUSH protocol is already implemented. Expose this partition
   subview as a whole device to fsd (`%writable=1`), not the GPT whole LUN.
5. A real native file client creates/writes/fsyncs/renames a file, fsd cleanly
   unmounts with acknowledged flushes, then a later independent boot reads it.
   Journal replay and writes are confined to the newly provisioned view.

Tests must cover exact GUID/CRC/index/slot-evidence mismatch, exclusive end and
overflow, every non-whitelisted CDB/direction, source cache ownership, short or
unknown completions, flush failure, no-doorbell refusals and cross-boot file
persistence. No change in this proposal has issued a phone media write.
