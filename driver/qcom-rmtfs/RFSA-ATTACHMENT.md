# Fixed sealed backing and RFSA attachment

The integrated software evolves123 to `(authority,wlan,backing,0,0,0) -> session`.
The backing is mandatory. There is no empty/negative-provider compatibility path
in the native executor.126/127 are unchanged. No caller supplies a physical
address, LUN, VMID, packet, peer, epoch, path or timeout.

Physical preparation is qualified on handset3563e30d: sealer2 read1568 blocks,
sealed the four actual Memory staging owners into private kernel copies, and
scrubbed backing/source owners in282535729ns total. See
`results/oneplus-6/port-20261111/rmtfs-seal-2/`. This establishes that finite
path; NV content provenance remains the trusted user-publisher attestation.

The fixed factory is integrated; physical qualification is pending. The source-pinned stock node is
`/soc/qcom,rmtfs_sharedmem@0`: compatible `qcom,sharedmem-uio`, reg0+200000,
reg-names `rmtfs`, client-id1 and empty guard-memory. It allocates exactly
202000 bytes of fresh, zeroed, kernel-private NC pool memory, and a disjoint
4KiB private NC descriptor. Only `[base+1000,base+201000)` is assigned from
HLOS3 to HLOS3/MSS_MSA15, both RW. The two4KiB separation pages remain HLOS.
They are XPU separation pages, not unmapped CPU guard pages. All extents end
at or below4GiB. There is no user mapping or address operation.

The factory requires opaque exact-FDT admission, a retained exact immutable
wlanmdsp Asset, and the actual finite discovery guard. It obtains the actual
process/epoch from the authenticated RETAINED MSS startup backend and calls
its existing live/power/watchdog/SMP2P checks before and after the fixed secure
operation with the exact owner in CAS-exclusive static custody. Under RETAINED
the transaction moves the SAME Box/backend/epoch into a private static cell,
then releases the spinmutex before preemptible SCM. Contemporaneous public
operations return Busy. A healthy definitive operation restores that same Box;
uncertainty retains it in the static cell until reset. Actual DAIF is saved,
IRQ/FIQ unmasked for standard SCM, and exact DAIF restored afterward. It uses the one shared SCM
serialization lane. One original assignment plus interrupted resumes is capped
at16 frames and250ms, clipped to the actual guard deadline. Returned A6 is the
only continuation cookie; original arguments are rebuilt. A0=0 AND A1=0 is
required. Known rejection releases the call lane but never the assigned-memory
owners. Unknown/limit/deadline continuation keeps the lane sticky. All owners
are pinned before first issue and remain pinned until reset. No reclaim or
fallback assignment exists.

Attachment and lock order

- Input dispatch checks exact WRITE discovery authority, immutable READ/noWRITE
  OEM wlan module, and READ|WRITE nontransferable RmtfsBacking; reserved words
  are zero and handle identities differ. It reserves only the backing slot
  through the existing internal reservation helper (no TRANSFER requirement).
- Verify backing.ready, exact Process identity and actual sealed issuer phase;
  retained issuer/profile1/domain Arcs provide custody. Private copies no longer
  depend on later UFS activity; bind/seal quiescence checks remain unchanged.
  Under the backing's private short mutex, claim Fresh->Attaching once and
  release that mutex. All duplicated backing handles share this state. No
  backing mutex remains held while acquiring the MSS lifecycle lock.
- Allocate/account all bounded CPU resources before borrowing the6s discovery
  guard: baseline copies6.125MiB, zero overlays4*16MiB, four sector-valid maps
  totaling128KiB, one2MiB bounce buffer, and bounded protocol queues. These are
  explicit account charges for ordinary Vec backing, not unaccounted storage.
  CPU allocation/copy failure poisons attachment and performs no advertisement.
- Borrow the existing fixed6s, one-use discovery guard. Validate current actual
  authenticated MSS owner/process; derive the epoch internally; create the
  fixed shared buffer under the existing SCM lane. Retain backing, asset,
  buffer, power and all RAM before any advertisement.
- discover already holds RETAINED through its loop. Its Scoped Edge borrows
  the exact current Owned+guard and validates the buffer's same private epoch
  and process plus existing live state. It must NOT re-lock RETAINED. No numeric
  epoch supplied by user code can qualify this receipt.
- At final publication use existing one_guarded_consuming under one handle-table
  lock: validate reservation, install opaque session, consume backing handle,
  verify actual Ready/live/guard, finish attachment and guard handback. Any
  failure restores handle slots atomically, while global attachment remains
  poisoned and all device-visible resources remain retained. Removed owners
  drop only after unlocking. No observer sees a partial installed session.

Protocol seam

qcom-rmtfs depends on wcn3990 for QMI/QRTR, so FirmwareDiscovery cannot import
Model directly. Add an internal generic FileServices provider. The actual kernel
provider owns the attachment/Images/Buffer. The old unavailable provider is
permitted only as an explicit CPU test fixture. There is no production default.
The existing Scoped Edge supplies bounded file-context checks and scoped RFSA
range read/write; no new public ABI method is introduced.

The provider implements fixed service14/v1/raw1 listener68, and RFSA28/v1/raw257
listener69, disjoint from TFTP2/transfers3..66 and locator67. It binds the remote
node only from actual HELLO; each service learns one remote port from its first
strictly parsed request and rejects a changed peer. The first actual Fs1 OPEN
was node0port9 and occurred without RFSA advertisement; no universal pre-OPEN
RFSA ordering is claimed.

Use a bounded immutable request queue, one active commit/publication receipt,
and private monotonic tickets. Receive only enqueues validated QMI requests;
service polling commits the next request when the prior real send receipt has
completed. RMTFS uses actual Model caller generations/transaction-replay ledger.
Unknown aliases receive the source-defined unavailable OPEN result; OEM backup
aliases remain unmapped. OPEN/CLOSE/ALLOC/IOVEC support exactly four sealed
baselines. Writes commit only to RAM overlays; no UFS/media/NV writer is retained
or invoked. ALLOC returns only the owned interior. RFSA GET_BUFF_ADDR0x23 accepts
client1 and nonzero size<=2MiB and returns that same interior only after secure
success. Other requests get only source-qualified rejects; unknown formats
cannot obtain a successful response.

Before any NC payload access parse and validate all<=255 IOVEC entries, absolute
u32 offsets inside that interior, sector ranges and aggregate<=2MiB. Use only
requested intervals through bounded Memory.read/write and preallocated bounce
RAM. Do not sweep the entire shared region. Complete WRITE snapshots and RAM
commits before making success response bytes accessible. For READ, commit only
the requested NC intervals and read them back before publishing its reply.
Each operation has a 1 s cap (was 250 ms; a 2 MiB read used 152 ms of it) clipped to the same whole guard. It checks
ownership fully (guard, modem power with its AOP mailbox, modem watchdog, SMP2P) at its begin and end and at least every
20 ms between, and identity, epoch and its deadline on every 64KiB chunk: one full check cost 1.55 ms on the 6T, and
four per chunk made a 2 MiB read take 425 ms. GLINK edge operations follow the same 20 ms rule. Retained request/reply and caller-generation receipts protect the
APPS side; no assertion of atomicity against an arbitrary misbehaving Q6 writer
is made. All replayed READ data remains tied to the actual retained generation.

An advertised flag is set only after the actual GLINK publication receipt.
Completion of a request requires its matching send receipt; no timer substitutes
for ACK. Ready additionally waits actual matching GLINK RX_DONE6/14 completions;
local last-fragment publication is not confused with remote GLINK completion,
a QMI/media ACK, or permission to reclaim shared memory. Ready requires all four real ads (TFTP, locator, RMTFS, RFSA), drained
queues/receipts/locators, completed TFTP transfers, and actual service45/v1.
Restart, unexpected peer, malformed frame, ownership/guard/SCM uncertainty or
partial payload commit poisons the entire service and keeps owners pinned.
There is no repeatable retry, longer wait or fake endpoint.

Implementation review boundaries

The reviewed14-file integration is applied: actual FileServices/Scoped routing,
mandatory backing-slot consumption, one-shot attachment and the combined native
UFSD checker now prepare/seal then start MSS/discovery in the same Process.
The first cohort keeps UFS stopped. Subsequent OS I/O needs its separate reviewed
lifetime contract. Cancellation before the completion callback poisons Claim
through actual Acquisition Drop, even if backing handles restore. Test
rights/shape/pre-effect refusal, cross-process and duplicate attachment, all
pending/send/replay/generation cases, wrong peer/ranges, reset/uncertainty and
partial-copy failures before the first physical service cohort. Preserve the
same6s discovery window and accepted WDT18s bite; no new physical action is
qualified by the current CPU tests.
