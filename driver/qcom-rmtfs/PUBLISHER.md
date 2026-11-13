# Fixed trusted publisher126/127

Native bind/seal passed on handset3563e30d:1568 fixed reads, actual Memory
staging, kernel private copies, publication and backing/source cleanup completed
in282535729ns. See `results/oneplus-6/port-20261111/rmtfs-seal-2/`.
This is trusted user-publisher content attestation, not kernel per-CDB proof.
The genuine RMTFS/RFSA attachment is integrated for software qualification;
physical shared-buffer/service readiness remains unqualified.

126 `rmtfs_publisher_bind(grant, ufs_lease, ufs_domain,0,0,0) -> issuer`

127 `rmtfs_backing_seal(issuer,fs1,fs2,fsg,fsc,0) -> backing`

Cold admission requires the observed ABL runtime board-id8/0 exactly. The
preloader DTB board-id0/0 is refused. All compatible, MSM, UFS and register
predicates remain unchanged; evidence is
`results/oneplus-6/port-20261111/cold-metadata-1/`. Host fixtures change only
board-id to the observed value and do not reconstruct a full runtime tree.

The bootstrap grant is an exact platform-issued RmtfsPublisher resource
(base1,size1). Its cold grant can pass through normal init/spawn channels.
RESOURCE_SUB is denied; all its duplicate handles share one global attempt.
Issuer/backing objects are process-bound and lack TRANSFER, MAP and EXECUTE.
They expose no payload, address, LUN, epoch, range, protocol or digest operation.

Bind checks exact input types/rights, zero reserved arguments, this passed
actual process/epoch/CoordinatorHeld profile1 lease and this passed fixed UFS
SMMU domain. The domain must already have its actual namespace installed and
be healthy; final transfer/task lists and doorbells must be zero. Allocate and
map the actual8KiB control buffer BEFORE bind, so its previous namespace-handoff
guard has completed. Bind retains those exact owners, not a boolean or a global
Domain lookup. Domain/list observations do not prevent a trusted user MMIO
writer from restarting DMA: single-threaded no-restart behavior remains a
reviewed user-publisher obligation.

The deliberate policy is one ATTEMPT per boot after typed preflight/account
admission. A missing watchdog provider, contention or insufficient window also
burns the global attempt; restoring a failed call's grant handle does not make
it usable again. No failure is interpreted as permission to manufacture a new
epoch or retry. Actual admitted guard/effect failures are permanently poisoned.

A distinct one-use snapshot ticket has a hard4s maximum, clipped to actual
conservative remaining bark time minus1s, and refuses below2s. It is separate
from the UFS namespace-handoff guard, has no pet/renewal and remains active
across the trusted user's fixed reads/drain. Ordinary unguarded boots refuse.

Seal requires distinct issuer/source handle identities and four distinct plain
private ordinary RAM Memory owners of2097152,2097152,2097152,131072 bytes. Source
views need READ and must lack WRITE; no TRANSFER right is needed for the kernel's
internal consumption reservation. Existing writable mappings/duplicates are
not revoked. The publisher attests actual fixed metadata-validated reads and
keeps staging stable and unreachable by DMA through the copy. The kernel has
no per-CDB or actual media-content receipt; input immutability is not claimed.

Seal requires at least250ms left on that same snapshot ticket. It validates
owners/quiescence before allocation/copy and after copying, allocates/account-
charges all four private outputs before reading a source, and copies at most
64KiB per checked chunk (98 total). The same250ms absolute deadline is retained
through output install/input consumption and the final locked owner/deadline
verification before watchdog handback. The complete operation remains inside
the original ticket. Expected fixed GPT identities are tagged in backing as
expected metadata under publisher attestation, not kernel-observed evidence.

One real output identity is reserved before effects. Source/issuer handles are
validated before reserve_transfer, then their exact slot tokens are retained
through copying. Under one handle-table lock the final helper validates every
reservation and Process identity, installs the output, consumes inputs, and
runs final verification/completion. Failure removes output/restores inputs
under that same lock; the issuer remains poisoned. Removed Entry owners drop
only after unlocking. A guessed output handle cannot observe partial install
or rollback; process-exit cancellation/stale slot tokens cannot alter a new
owner. Bind consumes only its bootstrap grant; it publishes its issuer without
ending the snapshot ticket.

Before the first source byte is read, pending publication owns every private
copy. Unknown results retain those copies and actual owners until reset.
Healthy close of unattached backing scrubs private frames before freeing them.
The native checker uses four actual ordinary Memory staging mappings, the
existing exact fixed NvSnapshot, actual safe drain, opaque seal and close. It
scrubs and releases source mappings, prints only count/elapsed/status, and
requires total<=4s. It never changes123, starts MSS, allocates RFSA memory,
issues SCM or advertises14/28. Future attachment/service work needs review.

`tools/check-kernel.py` executes actual backend, HandleTable/Resource, strict
input and atomic publication source on synthetic CPU owners. It extracts the
actual new lease binding/validation and SMMU scope/verification bodies; simulated
Coordinator/namespace/list/clock boundaries are explicitly CPU fixtures. It
installs no native provider or physical mapping. It tests rights, source kinds,
fixed scope, duplicate grant burn, account exhaustion, timeouts, immutable-copy
isolation, stale reservations/process exit, rollback and concurrent guessed
handle observation. Actual watchdog Core source separately tests one-shot
snapshot clipping/exclusion/no-pet behavior; native builds validate the real
registered wrappers. These checks do not create hardware/provenance proof.
