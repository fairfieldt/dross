# Fixed inactive-OS scratch service

Root reviewed actual both-copy GPT and fresh successful-slot flags. This code
deliberately sacrifices the first8MiB of successful Android `odm_a`, preserving
slot `_b`, userdata/ADB, all other extents, GPT and every other LUN. It does not
change boot-control flags. Hardware source: `os-identity-1/observations.json` in
the primary OnePlus port results. No native write is yet claimed here.

`probe::scratch::ScratchDisk` is separate from ordinary `PhoneDisk`, legacy
`Disk` and `NvSnapshot`. Its only writable view is LUN0, first1550144,
2048blocks4096B (exclusive end1552192). Open consumes the existing power/SMMU
owner's Probe, validates fresh both-copy metadata against exact disk/header/
table CRCs, candidate entry indices/names/bounds/type+unique GUIDs/attributes,
and rejects actual Unit0 write protection. It sets one fixed fence; there are
no caller-selected media operands, writable bootstrap flag or reset fallback.

WRITE10 is count1, clean reserved bits, exact ToDevice UPIU/UTRD/PRDT and one
private cleaned4KiB source. CPU-owned source is never invalidated as a device
destination. The actual CDB is checked again before the doorbell. FLUSH is
fixed-range SYNCHRONIZE CACHE10, IMMED0, LBA1550144/count2048, with exact CDB and
response checks. Any post-submission failure is terminal, pins custody, and
cannot trigger retry, restore, cleanup/reclaim or another acquisition. Existing
500ms command and4s whole Probe limits remain; the independently qualified18s
boot watchdog remains the hard recovery bound. No pet/deadline renewal is added.

`make-scratch-image.py` generated two byte-identical8MiB journaled ext4 images
using pinned UUID/hash seed/time/config. The clean image SHA256 is
`6e68d6f228c497331f02ecc065a2726d2b4e3d8edd3b4c55f3d806efea594c17`.
The provisioner copies and checks that exact size/SHA before power or I/O, then
writes2048 blocks, requires acknowledged range FLUSH, and compares all2048
readback blocks. Cached counters and elapsed time are diagnostic; no hardware
latency estimate substitutes for the fixed deadlines. A failed partial write
can destroy the intended `_a` area and cannot affect out-of-fence media.

The separate service never formats. It offers INFO/READ/WRITE/FLUSH through an
ordinary64KiB CPU window, retaining the sole process-bound power/domain owner.
Timed receives use the unchanged whole Probe deadline. Clients receive no DMA,
MMIO or other-media authority. Dirty writes do not earn a successful stop
receipt. A future combined NV seal plus filesystem owner must share that sole
UFSD process/domain; this finite cohort does not start a competing owner.

The write client uses actual fsd file RPC: exclusive create,8192B write, fsync,
rename, directory sync and exact reopen/read. After closing file capabilities,
it requests existing fsd service op19, requires the clean-unmount status, and
then requires a separate actual UFS empty-list-stop status. Only then can the
checker exit0. A fresh third boot uses the same block service with fsd read-only
and exact-file verifier, proving persistent bytes without journal replay.

`capture-scratch.py` produces three explicit configs and five compact modules,
with fresh actual Rust/C/header/build input hashes and an unchanged-source
receipt. Its Zig wrapper adds only dep-info flags. Root alone reviews, packs
fresh entropy and performs physical media operations. The captured image and
modules stay immutable until those named consumers finish.

Host tests use a sparse full-geometry model rather than allocating124GiB. Typed
identity positives come from captured observations; unprinted GPT arrays are
not reconstructed. Separate actual parser negatives cover backup damage before
write. Seven scratch cases cover identity/fence refusal, dirty DMA source,
terminal WRITE/FLUSH faults and full2048-block write/flush/readback. The exact
image also passes actual fsd/lwext4 C write/sync/reopen and independent e2fsck on
a disposable host file. These are not phone persistence or power-cut evidence.
