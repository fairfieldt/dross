# Reset-only HDA retained owner

Native129 accepts the reset-HDA D0 NoWrite lifecycle in the NoHold control
configuration. This checkpoint uses functional base17cb7c7 and the corrected
freeze2 implementation. Native126 separately established the cold
configuration/CRST0/WAKEEN0/STATESTS0 observations. Read-only122,126 and the
freeze1/freeze2 image/source archives remain immutable. This does not accept
FBHold compatibility, D3, audio or actual S3, or establish Hold causality.

`deck-hda-owner` accepts only0401/1002:1640/rev00/class040300/subsystem1e44:1776,
raw header80 and unchanged16KiB32-bit nonprefetchable BAR0. It reuses the
reviewed bounded PCI qualification and at most0400/0402 command-word stores:
INTx masked before MSE is enabled, BME staysoff, MSI must already beoff, D0/
PMEoff and pending/error/layout guards must remain exact. No activeBME clear,
PMCSR/controller/codec/reset/IRQ-routing/DMA operation or D3 policy exists.

Initialization requires wholeGCTL0, WAKEEN0 and STATESTS0, with a repeated
GCTL0. A nonzero GCTL immediately refuses; CRST1 has no stop/reset fallback.
The only MMIO reads are GCTL, the two reset-persistent registers, then GCTL.
No reset-default RUN/GCAP/interrupt/auxiliary-engine reads are used as extra
live-engine proof. HDA1.0a §3.3.7 defines CRST0 as acknowledged controller
reset and explains the wake exceptions; this is the narrow state being owned.
BME0/PCIe TransactionsPending0 is not a universal posted-DMA-drain proof.
Nothing here supplies audio, CCP/ACP ownership or S3 readiness.

The original private PCI endpoint is duplicated before OPEN. The retained
READ-only mapping and exact normal pcid owner index are never released. Only
initialization may make the two literal command stores; writes are locked
permanently afterward. The adapter permits read access solely for successful
initialization and accepted phase revalidation, otherwise refusing device
traffic. Every hardware uncertainty, protocol fault, EOF or reply loss
permanently quarantines the adapter. Even a healthy control EOF after graph
completion holds backing and prohibits future hardware access until reset.
External process death would still trigger pcid's ordinary EOF cleanup and is
not a validated recovery path; the process/server must live until full reset.

## Private control contract

Private test-image routing:

```
channel hda-power
native deck-hda-owner @hda-power=control %cpu=0
...
native system-pmcheck @hda-power=hda ... %stage=sleep %cpu=0
```

No HDA native-check/ready/System capability is present. This endpoint identifies
the trusted coordinator role solely through init's exact module/control routing;
it is not public program-identity evidence. Each test image must bind
the exact reviewed NoWrite kernel and existing D0 pcid. System-suspend59 wire
flags alone do not prove which final callback was compiled. This source does
not authorize an image with actual SLP_EN writes or D3-capable participants.

Request is32 bytes: HDP1[4],op:u32,epoch:u64,sequence:u64,flags:u32,reserved:u32.
Reply is64 bytes: HDA1[4],echoop:u32,echoepoch:u64,echosequence:u64,status:i64,
state:u32,phase:u32,generation:u64,checked_ns:u64,reserved:u64. State is
ResetOwned0/Sealed1/Quarantined2; phase isCold0/BeforeGpu1/NoWriteRestored2/
Failed3. Unknown framing/attachments/reserved fields refuse and quarantine.
Epoch and sequence are nonzero. Sequence strictly increases; only an exact
latest request replays its cached reply without another hardware operation.
A stale or changed-sequence replay cannot reopen a failed owner or replay an
old healthy acknowledgement after quarantine.

Seal1 requires flags0, ResetOwned, a newer epoch, and a fresh reset-only
check; it entersSealed/BeforeGpu. The control adapter is then unable to read
config/BAR/MMIO outside another accepted operation. Query3 requires flags0 and
the current epoch and is strictly cached: no hardware access or fresh-stamp
claim occurs while GPU/supplier PM is in progress. Restore2 requires the same
sealed epoch and exact flags7: the trusted caller attests a completed NoWrite
ENTER, checked PCI D0/BAR restoration and resumed GPU supplier. The coordinator
also requires successful PCI Thaw. These flags are a private caller obligation,
not independently verified kernel/public identity proof. Only then may a fresh
reset-only check produceResetOwned/NoWriteRestored. Any drift refuses without
reset/stop/cleanup. Every fresh check has its own5s monotonic budget plus at
most the current1s PCI reply; only initialization has preceding LIST/OPEN
reply bounds. Device traffic is sealed between calls.

Generation changes only after successful hardware validation. Query replies
preserve that generation/check timestamp and cannot claim continuous current
hardware state. This implementation is one planned coordinator epoch/pass,
then retained until reset; no public runtime suspend loop is offered.

## Conditional D0 NoWrite coordinator

With no HDA handle, existing `system-pmcheck` stage behavior is unchanged.
With the private HDA endpoint, only its typed D0 NoWrite path is selected;
other stage modes retain capabilities without starting transitions. The flow
startsHdaSeal, then cached HdaQuery before each later phase. It queries again
before ENTER, calls the actual privileged ENTER, and accepts only exact
KERNEL_READY/NoSleep. RESUMED, missing-ready/unknown flags, failed ENTER or
PREFLIGHT alone grant no restoration path. A mismatched actual-sleep kernel
could already have slept before the runtime result is rejected; therefore the
reviewed NoWrite kernel/image binding above is mandatory.

Recovery is checked PCI Restore → ACPI Abort → PCI Thaw → GPU Resume → fresh
HdaRestore → USBs/Wi-Fi/touch/window restore, with cached HdaQuery before each
step and after the final one. Native runtime fields require successful typed
NoWrite entry, PCI restoration/thaw and GPU resume before it emits Restore's
flags7. An owner EOF/death/timeout or any phase error stops every subsequent
operation and retains service capabilities. Liveness is sampled at bounded
phase handoffs, not an atomic guarantee against death immediately afterward.
The process keep-alive contract remains mandatory. There is no speculative
unwind after an uncertain stage and no new PREFLIGHT restoration authority.
After the5s post-recovery observation, a fresh cached Query must succeed
immediately before publishing the distinctNoSleepRestored marker. A failed
observation/final Query/publish retains all control and sends no successful
completion. After successful publication the coordinator and HDA endpoint
remain alive until planned reset; there is no normal completion EOF. The
native finalization uses an Infallible held type and cannot reach main exit0.
Liveness is still a checked handoff, not an atomic process-life pin.
The final acknowledgement remains the distinctNoSleepRestored marker, never
S3 success. Already-completed driver restoration is not claimed to roll back.

## Verification and limits

Tests execute the actual reset-only scanner, private state/protocol machine,
client framing and conditional coordinator order. They inject replay, wrong
epoch/state/flags, controller/PCI drift, query/death/timeout failure at each
phase, write faults, deadline expiry and post-GPU reset revalidation errors.
Queries while sealed and their exact duplicates perform zero hardware reads.
The original36 scan/command tests remain, plus10 reset-owner/protocol tests,
3 exact pcid capture/owner-EOF tests and26 coordinator tests (14 existing +12 new).

The unchanged real pcid Session accepts the captured known0401 PM/MSI/PCIe/
vendor/VSEC layout through D0 Freeze/Restore/Thaw while retaining normal owner,
no domain and no vectors. It verifies VSEC metadata without replaying opaque
vendor data and keeps BMEoff. Unknown capability/identity still refuses. Owner EOF in Frozen or Restored
quarantines the unchanged actual Session, preserves its snapshot/epoch and
refuses further Restore/Thaw without writes. Native pcid release returns
before function/domain/IRQ cleanup in that non-Running path. That
fixture isolates the function at rootbus4 to test its parser; it creates no
new topology policy, lease exception or IRQ/IOMMU bypass. Real Deck bridge
routing remains subject to the existing pcid and kernel gates. No pcid, RT,
init, kernel or storage source was changed.

The full4096-byte config fixture is from boot70's Stock0401 dump; tests model
only native126's accepted command0402/PMCSR0/MSI80 values. Stock wasD3 then;
that is not new native D3 evidence. Primary reset/wake references are archived
in results/deck-20261104/hda-retained-owner-audit-1. Native128 used held119's
D0NoWrite basis (fa120 GPUD/kernel11dd) with the owner/coordinator/private
routing added. Native129 removed only the Hold invocation from128; the helper
blob and every other module/timer remained byte-identical.

## Native acceptance and limits

Native128 accepted cold reset ownership and fresh Seal, then GPU suspend
failed at the existing bounded GFX-stop poll with-110 at51.490038s. It did
not reach HDA Restore, PCI freeze, kernel ENTER or final publication. This
remains partial evidence; it does not attribute the GPU refusal to HDA or Hold.
See results/deck-20261104/boot128.

Native129 completed the D0 NoWrite NoHold graph. Seal completed at50.420310s
before GPU suspend, with epoch50403168726/generation2. Actual ENTER returned
NoSleep/flags1 at55.177897s after checked kernel restoration. GPU Resume
completed at57.293282s; fresh HdaRestore completed at57.801547s, using the
same epoch, sequence16/flags7 and generation3. Across cold initialization,
Seal and Restore there were six GCTL0, three WAKEEN0 and three STATESTS0
reads. No reset-default engine reads were used as extra live-state evidence.
Sealed MMIO exclusion is backed by source/tests, not a hardware bus trace.

The final5s observation began at60.734721s. Fresh cached Query sequence21
replied at65.735099s; init accepted the exactNoSleepRestored ACK at65.736152s,
and the coordinator logged control retention at65.736634s. No normal control
EOF was observed. These remain checked liveness handoffs rather than atomic
process-life guarantees. The same retained Vulkan device produced exact
pixels at90.063184s, fresh window checks passed at111.706154s, and a wired
1MiB round trip matched SHA25619b04748f02884b8ffea060a6bb3b7ee298899b9cdcc80a9b58d214d0f139c0a.
The parent verified the return to Stock SteamOS.

The corrected coordinator ELF was0082958a240704a53d54857cc1a2c934de9974422e5047890be644ecaed49142;
owner ELF2bcc69e19a82f95cb080642f159401032cc2ec74f18e73dd700e6535251ad98d.
Freeze1 is preserved/superseded; freeze2 supplied the final Query/publication
and keepalive correction. Functional source in this checkpoint matches that
corrected freeze; only acceptance docs were updated. Evidence is archived in
results/deck-20261104/boot129/{acceptance.json,HDA-phase-proof.json,
native-latest-log.txt,ethernet-after.json}, plus hda-retained-owner-{1,2} and
hda-nohold-control-image-129-1. This accepts only reset-HDA D0 NoWrite/NoHold;
no FBHold causality, PCI D3, positive native Release, audio, actual S3/FACS
wake or physical post-cycle input result follows from this run.
