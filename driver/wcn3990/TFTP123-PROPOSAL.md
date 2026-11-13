# Mandatory WLAN asset for fixed123

Status: integrated and software-qualified. The mandatory-asset123 contract and
bounded TFTP executor are registered in the production kernel. The first
physical cohort verified the asset and published its fixed advertisement;
GLINK consumed the extra packet, but no RRQ arrived (requests0/rejected0/bytes0).
The same6s guard ended the test; no file transfer or WLFW endpoint is claimed.
Authorized Android ADB returned automatically in40.14s. Original
approval/application and acceptance manifests remain immutable in the primary
archive; hardware evidence is under wlfw-tftp-1/.

The second physical cohort proved the raw exit is a poll Deadline after the6s
window: rx46, tx19, four real advertisements, peer HELLO, no service45 candidate.
This closes the timeout diagnosis. No larger timeout is proposed.

## Exact input

Evolve the existing call to `wlfw_discover(authority, immutable_wlanmdsp)`;
arguments2..5 remain zero and output remains the opaque process-bound session.
There is no no-firmware path or additional compatibility switch.

The exact public OOS11.1.2.2 asset is the retained OTA's
`image/wlanmdsp.mbn`,3035876 logical bytes, SHA256
`6c1490cd0af190f61622ffba6a74060fb81b7dafbe022d87e0fc3bb30a506265`.
A whole-page module is3039232 bytes and must have3356 zero padding bytes.
The official OTA is2107631950 bytes, SHA256
`728d3bf37b12204024fb3db51489fad66a72b6e44071f727c1f79019945d71ef`.
Existing extraction verified payload/partition/operation hashes. No new handset
capture, factory calibration, alternate firmware or writable file is required.

The real dispatcher requires WRITE on the exact WlfwDiscovery1/1 resource,
READ and no WRITE on the asset handle, `is_immutable()` and `!writable()`.
It rejects widened handles, missing operands and nonzero reserved operands
before the backend. The backend repeats authority and immutable/size checks.
A bounded streaming SHA256 and zero-tail check run before any service effect;
only the exact hashed immutable owner can later supply logical file bytes.
The source owner is retained before IRQ/allocator/index/server publication and
through every failure. No ELF address is staged or turned into a host mapping:
the asset is a monolithic Hexagon user-PD ELF with virtual addresses, served as
unchanged bytes to the modem's own signed loader.

`src/wlan_asset.rs` implements this opaque retained-source verifier, using
SHA2=0.10.9 with no std/asm; the dependency already exists in the main lockfile.
Its production crate declaration and dependency are registered.
`tools/check-wlan-asset.py` executes the real3MB OEM input and negative padding,
size, digest, lifetime and read-bound cases; no_std A64-softfloat also compiles.
The kernel adapter must own the actual Arc<Memory>; no synthetic provider is
installed in production.

## Fixed protocol and ownership

The actual linux-msm tqftpserv source publishes4096/version1/instance0. On the
wire the NEW_SERVER instance word is1. Linux QRTR and the R11 router construct
the20B record from command4/service/instance/local-node/local-port. The existing
R11 control-port bridge remains in force. Local port numbers are a private
software namespace, not guessed hardware resources: listener2 and a fixed
bounded non-reused table3..66 are used. No caller selects these values.
The peer node is learned only from the validated HELLO on this authenticated
MSS edge; the physical capture learned node0. Do not hardcode an invented peer.

After real GLINK open and peer HELLO, retain the listener/asset before queuing
one fixed advertisement. Mark advertised only after its actual last GLINK
fragment is successfully published. RRQ is admitted only to that listener,
from that actual peer, for the exact read-only wlanmdsp pathname. A transfer
binds the incoming peer port and one private local port before any response.
Every later packet must match both identities. Ports are not reused within the
finite boot, including after errors or uncertain publication.

The source-qualified RRQ options include blksize, timeoutms, tsize, wsize,
rsize and seek. `src/tftp.rs` fixes resource bounds at64 blocks/512KiB per
window, checks every logical offset/length, rejects block rollover and provides
no WRQ/filesystem path. Source protocol maxima are65464B blocks,65535-block
windows,255000ms timeout and100MiB rsize; Dross applies its smaller aggregate
bounds rather than allocating those unbounded windows. A remote timeout option
cannot extend the actual6s independent guard.

Every window is owned before the first FIFO effect. Only a successful whole-
packet publication receipt enables ACK retirement; ACK cannot complete merely
prepared/queued data. Partial ACKs remain within actual sent bounds; unknown
publication quarantines with no reconstruction/replay. QRTR flow-resume and
GLINK completion are distinct from TFTP ACK and firmware authentication.

The current upstream parser rejects explicit rsize0, while its README retains
an older stat example with that value. Numeric parsing presently accepts a
strict ASCII-decimal subset. These are recorded qualification boundaries;
source/actual request evidence must resolve them before changing a predicate.
Unknown assets and write requests receive a fixed source-defined error, never
arbitrary filesystem access. Whether this firmware requires an initial
server_check write or other services remains unobserved; no silent emulation
or broader authority is proposed.

Same-process MSS/power/epoch/lock/IRQ custody and the existing nonrenewable6s
full-window admission remain mandatory before any remote effect. The owner
rechecks live restart/fatal/ready withdrawal and guard health before effects.
The private session retains the exact asset, listener/transfer states, pending
packets and all existing resources across errors. Successful discovery still
requires actual45/version1 advertisement plus drained protocol queues and
finished transfers; TFTP EOF alone cannot make Ready. A real handle is installed
Pending before healthy guard handback/Ready, with no TRANSFER right. No QMI
capability, MSA, board, mode, arbitrary SMC/PA/VMID or network operation is added.

## Integration/review sequence

The approved, applied central change covers mandatory123/RT/checker inputs,
the actual immutable Memory adapter, retained verified asset, WCN declarations
and lockfiles, and the bounded firmware discovery executor. `discovery_tftp.rs`
connects that exact asset to the existing real GLINK Edge and Endpoint, owns
its listener/transfer ports, and marks receipts after actual packet publication.
Host protocol tests reconstruct the entire3035876B public OEM file byte-for-byte,
then require an actual modeled45/v1 advertisement; they also reject foreign
peers/ports, uncertain advertisement/data publication, restart and TFTP-only
completion. These are modeled remote effects, not handset evidence.

The actual registered mandatory-input helper is tested directly; its initial
rendered review version also matched the approved after-hash. Actual kernel Memory adapter/asset lifetime and zero-effect refusal
cases execute separately. Actual registered production kernel/native checker, publication and shared
x86/RV checks now pass. The first physical cohort uses the exact linked194-source
baseline recorded in wifi/tftp123-native-acceptance.json; subsequent Touch source
work does not alter those immutable artifacts. Physical acceptance remains
separate from this software qualification.

Files for the full integration are the fixed syscall helper/dispatch, ABI/RT,
existing native checker, qcom_wlfw and its private Memory asset adapter, the
WCN crate declarations/locks, the isolated TFTP/asset modules and the bounded
firmware discovery executor. Shared SCM, recovery, runtime guards, UFS/GPU power
owners and generic physical-memory policy are unchanged.
