# J413 transport proposal: shutdown stays asserted

This is a source/CPU proposal, with no native FIFO adapter. It adds fixed capture
memory and raw ADMAC period accounting to the existing sole `apple-audio` owner.
It changes no kernel resource, ABI, PMGR schema, init composition, codec, pin or
DMA behavior. Primary evidence: `results/apple-m2/20261110-preflight/audio/transport-source-1/`.

Hallow ticket 42 measured the existing **already-low** kernel checker: fixed
100 ms timer, AP88 latch `0x76a02` before/after, GPIO power `0xff` before/after,
one low store and zero high stores. Its readback was 5,250 ns after due. This is
one measured idle-boot case, not a worst-case IRQ bound, physical speaker mute,
250 ms protection, codec initialization, or permission to raise shutdown.

## Source binding

The authority is the exact pinned source, not a current branch name:

- [Linux 6ba0637d: ADMAC](https://github.com/AsahiLinux/linux/blob/6ba0637d1ed9a2e3639dd3fc9eca6cd0483a6434/drivers/dma/apple-admac.c),
  especially register definitions, `admac_cyclic_write_one_desc`,
  `admac_ring_noccupied_slots`, `admac_drain_reports`, `admac_stop_chan`,
  `admac_terminate_all`, `admac_config`, and SRAM allocation.
- [Linux 6ba0637d: MCA](https://github.com/AsahiLinux/linux/blob/6ba0637d1ed9a2e3639dd3fc9eca6cd0483a6434/sound/soc/apple/mca.c),
  especially `USE_RXB_FOR_CAPTURE`, `mca_request_dma_channel`,
  `mca_configure_serdes`, `mca_fe_enable_clocks`, `mca_fe_early_trigger`,
  `mca_fe_hw_params`, and `mca_hw_params`.
- [Linux 6ba0637d: machine driver](https://github.com/AsahiLinux/linux/blob/6ba0637d1ed9a2e3639dd3fc9eca6cd0483a6434/sound/soc/apple/macaudio.c),
  sense rate/startup constraints and speaker/sense routing; J413 DTS,
  T8112 DTS/PMGR and NCO driver from the same commit.
- [m1n1 cf37927d: ADMAC](https://github.com/AsahiLinux/m1n1/blob/cf37927d6bf47c502136e7d2c9e61f946b0b8745/proxyclient/m1n1/hw/admac.py)
  supplies four-word FIFO progress, overflow/underflow counters, opaque report
  flags, and the dangerous REPEAT behavior. Its counter-rate estimate is not
  dross sample-clock calibration. The same pin's MCA source marks interrupt
  bits read-sensitive: exclude both MCA INTSTATE/INTMASK from passive scans.
- [Linux 6ba0637d: DART](https://github.com/AsahiLinux/linux/blob/6ba0637d1ed9a2e3639dd3fc9eca6cd0483a6434/drivers/iommu/apple-dart.c)
  and [m1n1 cf37927d: T8110 DART](https://github.com/AsahiLinux/m1n1/blob/cf37927d6bf47c502136e7d2c9e61f946b0b8745/proxyclient/m1n1/hw/dart8110.py)
  establish stream-local TCR/TTBR and global/shared state. Linux's whole-DART
  reset clears all roots; it is unsuitable for inherited SIO state. m1n1's
  per-stream enable uses read/OR/write. No replacement/W1S assumption is needed
  to see that dross currently refuses another enabled stream.

`pinned-references.json` records all 15 complete identities. The CPU qualifier
requires the exact ADMAC file hash before extracting three complete C function
bodies, keeping their expressions unchanged behind host-only I/O stubs.

## Ownership and clock contract

| Block | Fixed binding | Sole owner and retained dependency |
| --- | --- | --- |
| Speaker shutdown | AP88, AP GPIO `0x23c100000` | Kernel typed low checker; trusted AP166 pin owner still holds whole-page RW. GPIO power/reset retained by the trusted PMGR owner. No exclusive authority claim against either raw-page owner. |
| Codecs | I2C1 `0x38/0x39`, I2C3 `0x3b/0x3c`; shared AP11 fault | Existing `apple-audio` owner only. AP88 low means codec access/feedback is not admitted. No codec transaction in this increment. |
| NCO | `0x23b044000/0x14000`, stride `0x4000` | Existing pure NCO arithmetic can plan 12.288 MHz for 48 kHz × 256. Clock owner must serialize parent changes, preserve unrelated channels and retain it through a clocked epoch. No native NCO writer yet. |
| MCA | clusters `0x238400000/0x18000`; switch `0x238300000/0x30000`; six clusters | Extend `apple-audio`, not a second MCA daemon. Speaker ports 0/1; headphone port 2 is separate. The useful four-speaker playback FE is PCM1/TXA ADMAC4; sense FE is PCM2/RXB ADMAC11, borrowing the speaker clocks. |
| ADMAC | `0x238200000/0x34000`, 24 hardwired channels; AIC760 on IRQ output 1 | Sole audio owner controls channel allocation and shared SRAM carveouts. Even channels TX, odd RX. SID2 covers the ADMAC master, not just RX11. Kernel owns translated DMA/IRQ mediation; applications receive neither MMIO nor DMA grants. |
| SIO DART | `0x235004000/0x4000`, SID2, AIC769 | Kernel only. Preserve every other SID's enable/TCR/TTBR and inherited tables. SID0 is the SIO coprocessor path in the DTS and must not be assumed unused. No global reset, bypass, identity or ASC-resource substitute. |
| PMGR | AUDIO_P `0x218`, SIO_ADMA `0x2a8`, MCA0/1/2 `0x2c0/0x2c8/0x2d0`; SIO_CPU `0x1c0` for DART | Shared sole PMGR owner; retain the complete parent closure. AUDIO_P is a shared MCA/ADMAC reset, never an audio-local recovery shortcut. MCA domains are externally clocked. |

The additional PMGR closure is SIO_BUSIF `0x1b0` → SIO `0x1b8`;
AUDIO_P and SPI_P `0x208` depend on SIO; SIO_ADMA depends on SPI_P+AUDIO_P;
MCA0/1/2 depend on SIO_ADMA+AUDIO_P. SIO_CPU depends on SIO, UART_P `0x210`,
SPI_P and DPA0 `0x2b0`; DPA0 also depends on AUDIO_P. GPIO `0x120` is independent
retained cutoff state. The current nine-node PMGR schema does not cover this
closure. Do not append nodes without validating the DAG, shared resets and
parent readbacks; this proposal does not change that schema.

MCA's pinned ordering enables the NCO parent before requesting its externally
clocked domain, then selects/enables SYNCGEN and MCLK. Before DMA start it resets
the selected SERDES, waits 50 µs, checks reset clear, selects sync and waits
another 100 µs. These are observed Linux requirements, not a dross timing test.
The switch driver's comment explicitly says some adapter semantics are unclear;
a fixed port/width plan needs native readbacks, not extrapolation to other modes.

## Concrete first memory/period increment

`periods.rs` checks a fixed 256 KiB backing plan: four nonoverlapping 64 KiB
periods, each four complete 16 KiB DART granules. One period is 4096 frames ×
eight interleaved S16 lanes, 85⅓ ms at 48 kHz. This is a **finite diagnostic
batch**. Four periods do not establish a continuous feedback service.

The descriptor is exactly four writes to one FIFO port: IOVA low, IOVA high,
byte length `65536`, NOTIFY `1<<16`. It never sets REPEAT, varies flags, uses a
physical address as an IOVA, maps a zero page, or truncates an out-of-aperture
layout. Report input is exactly four consuming reads: counter low/high, opaque
word and opaque flags. No report flag is called success, no sample timestamp
is invented, and no feedback stamp or cutoff-renewal method exists.

The ledger publishes each span at most once and associates raw reports in FIFO
order. Unknown/reserved ring bits, inconsistent full/empty pointers, partial
four-word progress, error/overflow/underflow counters, excess reports, I/O
uncertainty, owner loss and deadline/power/clock uncertainty are sticky. It never
retries a partial FIFO operation, clears status, resets a ring, recycles backing
or supplies an unmap/reclaim receipt. The scalar ledger cannot retain actual
kernel handles: the adapter must retain allocation, DART, MMIO, IRQ and PMGR
custody independently, including after a failed call or diagnostic completion.

The host qualifier verifies real backing span boundaries/canaries, every partial
word failure and final-boundary failure, full/empty behavior, finite exhaustion,
18 total tests including three exact C-body projections, and A64 `no_std`
compilation. The NOTIFY→REPEAT negative control must fail the C comparison. No
native hardware method is implemented or invoked by that test.

The minimal **actual native** next step after RO admission is allocation-only:
new zeroed, private, scope-pinned 256 KiB memory; one fixed below-4-GiB IOVA range;
map the complete granules **device-write only** for eventual RX11. Verify root,
TCR, stream enable, IOVA bounds and all other SID state before/after. Keep TX/RX
stopped, do not write any descriptor FIFO or start register, and do not unmap,
reset or reclaim. Emit exact allocation/map/readback receipts and retain to
watchdog reboot. This requires a separately reviewed kernel ADMAC/SID2 custody
proposal; there is deliberately no current grant or native adapter to fake it.

For that later capsule, keep DART registers kernel-only and publish one exact
J413/SID2 identity rather than an arbitrary device/stream selector. Its trusted
owner needs typed private allocation and the corresponding DmaDomain mapping
handle; application/Asahi-model endpoints receive neither. The existing
PrivateDma WRITE authority also permits explicit buffer/domain reclaim: an
**allocation-only** diagnostic must reject both reclaim operations for its fixed
audio scope in kernel admission, or explicitly remain a trusted-owner policy.
Do not describe it as enforced without that change. The first RO capsule instead
needs only exact RO Memory views/typed observation replies and a private PMGR
client; no Physical RW, IRQ, DmaDomain or PrivateDma grant. Extending the current
`audio_inventory::validate` with exact MCA/ADMAC/NCO/DART bindings and power
relationships must precede either descriptor. These are proposed capability
changes, not implemented bootstrap or ABI changes in this patch.

A later one-batch RX execution may use the reviewed words, with AP88 still low,
only after clocks, fixed RXB source/format, IRQ mediation, SID2 takeover and
bounded stop/cutoff sequencing have been admitted. **Do not promise it will
produce I/V:** the machine driver says sense returns no data while playback is
inactive, and the shutdown codecs have not been initialized. Zero TX data is
not a proof of no acoustic output, codec mute or valid sense. A sample-producing
clock/codec bootstrap remains a separate protected admission, not an implicit
side effect of this transport increment.

## Why current DMA resources cannot simply be reused

`kernel/platform/aarch64/dart.rs` has USB and ASC master types only. Domain
creation requires their exact stopped/disabled checks, rejects other enabled
SIDs, then installs a new root and enables its stream. Add neither a false ASC
master nor a new resource that skips those checks. Its map/unmap lifetime and
fault quarantine are useful patterns: complete privately owned 16 KiB granules,
explicit direction, pinned `Arc<Memory>`, stream-local flush, sticky failures,
and retained backing/tables on death. PrivateDma is custody, not DART isolation;
it does not by itself authorize this device or a physical-address DMA fallback.

Pinned ADMAC stop only writes TX_STOP/RX_STOP. Linux terminate additionally
resets rings and synchronizes software tasklets; it does **not** poll an explicit
bus-idle or outstanding-transaction drain acknowledgment. Empty rings, zero
residue and enable bits are useful observations but are not such a proof.
DART translation blocking/flush also must not be silently relabeled as an ADMAC
bus-drain guarantee. Until a concrete takeover and drain contract is qualified,
retain old/new device-reachable backing and tables through reboot; do not offer
trusted-owner reclaim or restart-after-fault. Any future stream-block proof must
cover in-flight transactions and other ADMAC channels sharing SID2.

## Exact additional read-only observations

First extend only a validated RO inventory. A mapped aperture alone does not
prove its power state. Read shared PMGR through its sole owner; take a bounded
pre/post snapshot with monotonic timestamps and the exact bootstrap identity.
Skip a block whose required power/clock admission is absent. Do not EnsureOn,
change NCO, select clocks, clear faults or recover by reset in this RO pass.

1. Read the 12 fixed PMGR words in `transport-ro-observations.json`, including full raw
   parent/domain state, plus existing GPIO/I2C identities and AP88/AP11 modes.
   AP88 must remain output-low/unlocked; GPIO must remain force-active,
   nonautomatic, nonreset/transition/uncertain. Record all PMGR states; an
   externally-clocked MCA currently off is a finding, not permission to power it.
2. ADMAC: TX/RX enables, SRAM sizes, raw 64-bit ADMAC counter (not sample timing), four outputs' TX/RX/global interrupt-state
   words; all 24 channels' control, bus width, SRAM carveout, FIFO configuration,
   residue, descriptor/report ring-state, four status and four mask words.
   Do **not** read `REPORT_READ` ports or write `DESC_WRITE`, stop/start/reset,
   IRQ status/mask, error or overflow counter clear. Nonzero SRAM carveouts and
   enabled channels are inherited custody, not free slots.
3. SIO DART: parameters, TLB command busy state, error/address words, protection
   and protection-lock words, enable bitmap, and every admitted SID's TCR/TTBR.
   Use reported SID count capped to 256 and the mapped 16 KiB aperture; retain
   all raw words without touching page-table memory. Do not clear errors,
   issue TLB operations, change enable/TCR/TTBR, or follow arbitrary physical
   roots. Capture both SID0 and SID2 plus all others, not just the target SID.
4. NCO channels 0/1/2: five configuration words each, retain raw encodings and
   decode through the existing qualified arithmetic. MCA clusters 0/1/2:
   MCLK/SYNCGEN controls, port enable/clock/data selections, TXA/RXB SERDES
   status/config/bit-start, TXA four/RXB two slot-mask words; switch adapters A/B. **Exclude
   MCA `0x700/0x704`** and any broad register dump: m1n1 identifies read-sensitive
   interrupt bits. These configuration snapshots are not sample-clock proof.

`transport-ro-observations.json` specifies offsets, fixed limits, power prerequisites and
excluded consuming/read-sensitive words. It is an engineering manifest, not a
runtime grant or generic offset-reading interface. A hardware reader still
needs its own kernel/source review and native fault/deadline qualification.

## Continuous feedback and Asahi userspace boundary

Keep `audiod` as the common application API. Its current finite HDA PLAY copies
one clip before DMA and means stopped on reply; its three-descriptor drain plan
is not an ADMAC transport. Add continuous duplex endpoints deliberately, with
fixed format negotiation, bounded immutable period snapshots, stream generation,
backpressure/overrun and disconnect semantics. Application PCM memory is not
ADMAC DMA backing. The trusted Apple owner sets codec gains/readbacks, clock
mapping, channel order, provenance and cutoff admission; it must not trust
client/model timestamps or accept a caller-supplied hardware period stamp.

The Asahi speaker model/userspace algorithm can run outside this owner after its
ALSA/control plumbing is replaced by narrow dross IPC. Provide immutable complete
8-channel S16 snapshots and owner-issued metadata; accept four attenuation
requests tied to that exact epoch/sequence. The model gets no raw MMIO, DMA,
PMGR, AP88/cutoff-high, direct codec or unlock authority. The trusted owner checks
bounds, reads back all four actual gains, then requests any future protected
renewal. The current native high profile is unavailable, so no model result can
activate output. A daemon ping or raw ADMAC report cannot renew the deadline.

J413 I/V lane order is left woofer I/V, right woofer I/V, left tweeter I/V,
right tweeter I/V. The codec byte-slot starts are 0/2, 4/6, 8/10, 12/14; both
speaker ports participate. Capture borrows playback clocks. A future continuous
adapter must establish the real start/end sample boundaries in one validated
clock epoch, preserve every frame with no hidden stopped/power/clock gap, and
prove channel/bit alignment, sampling rate, gain readbacks and sequence custody.
IRQ/report/copy timestamps alone do none of that. Missed/partial reports,
underrun/overflow, fault, rate/reset/suspend, model stall or owner loss invalidate
the epoch and trigger independent cutoff, while DMA memory remains retained.

Before native high admission the remaining separate evidence is unchanged:
bounded CPU0 FIQ-masked kernel work and remote Gate contention under controlled
worst-case workloads; AP88-low deadline receipts that straddle that work; all
four actual SN012776 mode/gain/mute readbacks; SDZ propagation/mute timing for
those modes; protected clock/codec initialization and the admission-to-feedback
interval. One low-latch test or this CPU batch fixture closes none of those.

## Reproduce the CPU qualification

After applying the reviewed source proposal, place the pinned 25,776-byte
`apple-admac.c` in the task's own reference directory. The script checks its
SHA256 before extracting anything, and performs no network or hardware work:

```sh
python3 dross/user/apple-audio/tools/check-periods.py \
  --work target/apple-m2/audio-periods/cpu \
  --evidence /Users/fairfieldt/dev/dross/results/apple-m2/20261110-preflight/audio/transport-source-1/cpu-recheck \
  --linux-admac target/apple-m2/audio-periods/reference/apple-admac.c
```

Use an empty `--work` directory. Host `cc`, `rustc` and the installed
`aarch64-unknown-none` target are required. Keep evidence logs, then delete the
consumed test executable, object, projected C and A64 library under `--work`.
This command does not build a kernel, native driver or boot image.
