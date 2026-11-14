# J413 protected speaker path

The current owner identifies controller prerequisites only. The actual native
inventory left AP88 low and performed no codec transfer or initialization.
Both controllers reported revision6 and SMSTA `0x10106`; bits`0x106` are not
admitted by the current transport. AP88 shutdown is the first blocker;
the unknown status remains a separate blocker after it. The
[muted-init window](#muted-init-window) now releases AP88 for one bounded,
kernel-cut window and admits the measured idle status; codec identification
passes on hallow. No speaker output, codec write or DMA is enabled.
Exact observations are in primary
`results/apple-m2/20261110-preflight/audio-hw/native-3/acceptance.json` and
`audio/muted-init-native-1/acceptance.json`.

The separate [controller-only gate](CONTROLLER.md) investigates host I2C reset
while AP88 remains observed low. It sends no codec request or status
acknowledgment and does not resolve protected startup or speaker output.

## Hosting and ownership

Asahi's speaker path combines four distinct parts: the Linux MCA/ADMAC/codec
drivers, the speaker feedback thermal daemon, sound/DSP routing, and kernel
volume interlocks. The upstream daemon opens an ALSA capture PCM, locks mixer
controls, reads the current playback sample rate, consumes4096frame S16
interleaved periods and writes hardware attenuations plus the volume-unlock
control. Its ALSA ownership, capture and lock behavior cannot be supplied by
the current finite-clip HDA protocol. See pinned speakersafetyd
`src/main.rs:197–216,237–347` and `src/helpers.rs:18–40,166–198`.

Keep the shared native application contract in `audiod`. Its Apple backend
must provide continuous playback/capture, bounded queue ownership, explicit
completion/cancellation and routing. Extend this existing `apple-audio` owner
for MCA, clocks, codecs and feedback; do not create another raw I2C or AP bank
owner. Keep the reused native `speaker-safety` model outside the hardware
owner. Only that trusted owner may supply completed feedback and gain metadata
or consume model decisions. Applications receive PCM connections, never
speaker unlock, raw register, feedback-provenance or protection-renewal grants.

The model adapter and `audiod::protection` guard already exist. They use the
fixed48kHz J413 profile, four speakers and4096frames of eight-channel S16 data
(65,536bytes). Current/voltage channel pairs are0/1 left woofer,2/3 right
woofer,4/5 left tweeter and6/7 right tweeter. The pinned model configuration
supplies the scaling and thermal constants; do not duplicate that math in a
driver. Full sample intervals must be contiguous within a validated clock
epoch. A DMA IRQ or copy completion timestamp alone is not that epoch.

## Concrete hardware dependencies

These are source-derived J413/T8112 bindings, not measured running state:

| Resource | Fixed binding and dependency |
| --- | --- |
| MCA | `0x238400000/0x18000` clusters plus `0x238300000/0x30000` switch; cluster stride`0x4000`, six clusters. Speaker ports0/1; headphone port2 is a separate endpoint. |
| ADMAC | `0x238200000/0x34000`,24channels, IRQ output1 on AIC760; even channels transmit, odd channels receive. |
| Feedback | Machine driver sense PCM2, MCA RXB; `rx2b` maps ADMAC11. Sense borrows speaker port clocks and produces no data when speaker playback is inactive. |
| Playback | FE PCM0 or PCM1 routes to speaker ports0/1. PCM1 supplies256bit frames; this is the useful initial four-speaker route. Its TXA uses ADMAC4. Do not silently combine unrelated FE clocks. |
| NCO | `0x23b044000/0x14000`, channel stride`0x4000`, J413 nominal reference900MHz. A48kHz/256bit frame requests12.288MHz. Nominal register math does not measure the actual reference or sample-clock phase. |
| DMA isolation | SIO DART `0x235004000/0x4000`, compatible`apple,t8110-dart`, ADMAC stream2, IRQ769. It is shared hardware; other stream roots must not be cleared or inferred idle. |
| PMGR | `audio_p@218` depends on SIO; `sio_adma@2a8` on SPI_P and AUDIO_P; MCA0/1/2 at`2c0/2c8/2d0` depend on SIO_ADMA/AUDIO_P and are externally clocked. DART uses SIO_CPU. |
| Codecs | I2C1`0x38/0x39` left woofer/tweeter, I2C3`0x3b/0x3c` right woofer/tweeter; all share AP88 shutdown and AP11 fault IRQ. Actual silicon IDs remain unmeasured. |

Board I/V transmit byte-slot starts are0/2,4/6,8/10,12/14 in model speaker
order. Both speaker ports participate in sense capture. The machine driver
sets16sense slots of16bits and RX mask`0xffff`; MCA crops the mask to the
requested capture channels. The board's zero-idle masks`0xf0f0/0x0f0f` are
part of the two-port configuration, not decorative settings. Source bindings:
`t8112-j413.dts:105–150,190–218`, `t8112.dtsi:787–795,957–1052`,
`t8112-pmgr.dtsi:272–279,434–478`, `macaudio.c:649–708,1055–1066` and
`mca.c:mca_request_dma_channel/mca_configure_serdes`.

Clock/power order matters. Linux enables the NCO parent before taking an
externally clocked MCA power domain, then selects/enables the sync generator
and MCLK. Codec mute/unmute needs clocks present. FE start resets SERDES,
waits50us, selects sync and waits100us before ADMAC starts. Shutdown keeps
clocks until codec mute completes. These must become checked, bounded owner
transitions with actual observations, not a list of unverified register writes.
The shared AUDIO_P reset affects MCA and ADMAC; neither may reset it
independently while the other or display audio may still be active.

The existing kernel DART master variants are USB and ASC. Audio needs a real
ADMAC master quiescence/retention contract, scoped private DMA and stream2
authority. Reusing an ASC grant or identity mapping is incorrect. ADMAC has a
four-entry descriptor/report FIFO. A period descriptor contains address low,
address high, byte length and NOTIFY flag. Linux consumes four report words
and advances by completed period count. It logs the report counter without
using it as a calibrated sample timestamp. m1n1 describes a24MHz counter and
uses report deltas for rate estimation; that is a starting reference, not an
accepted dross sample-clock mapping. Ring errors, overflow, partial report or
lost period must mute and invalidate the epoch, never invent missing feedback.

## Independent mute boundary

The existing kernel `Timer` sets an EXPIRED signal. It does not change hardware.
An owner thread noticing that signal is independent of the model process only
while the owner continues to run. It is insufficient against a stuck or dead
audio owner. The current session-reset watchdog is also not a250ms speaker
mute actuator.

Pinned Linux uses250ms kernel delayed work, independent of speakersafetyd.
Expiry removes the unlocked volume limit. In this source,
`snd_soc_limit_volume` reads/clamps/writes each codec control; it is more than
changing a userspace range. This is not evidence of an amplifier-internal
watchdog or AP88 timer. Dross requests mute on protection failure and must
implement its own physical adapter and independent deadline enforcement.

The recommended kernel cutoff is a board-fixed, one-way emergency AP88-low
action on an absolute protection deadline or owner loss. Its cutoff operation
exposes no arbitrary GPIO, level, I2C script or normal audio policy.
It must be qualified before implementation or use. Required contract:

- Validate J413/shared wiring, GPIO output semantics, LOCK/IRQ state and actual
  shutdown readback. Preserve other pin bits and pins. A latch observation alone
  must not be represented as four codec readbacks or DMA quiescence.
- Keep the GPIO domain available and nonautomatic for the lease. Deadline
  enforcement cannot wait for PMGR IPC or I2C. The sole PMGR owner needs an
  explicit no-off/no-reset retention contract; a past ReadState is insufficient.
- Sample one validated monotonic clock before/after arm and cutoff. Reject
  stale epoch/generation or expired renewal. Check that late cutoff actually
  happened; retain fault/custody rather than return a successful safety proof.
- Renew only from a new owner-completed continuous feedback interval and four
  sufficient actual gain readbacks. A model heartbeat or repeated decision
  cannot arm a later deadline. Keep the old deadline during a pending update.
- On deadline, owner loss, model loss, discontinuity or suspend, cut output and
  remain blocked. Re-enable needs a new owner-controlled initialization epoch;
  no stale acknowledgment or destructor may undo cutoff.

Normal AP88 release must also go through the kernel, sharing the cutoff's lock
and nonwrapping epoch. A userspace high store could be preempted until after
cutoff, then raise the line after the kernel had silenced it. Keep the audio
owner's AP mapping read-only. A fixed `BeginMutedInit` transition may release
only AP88, only after its bounded bootstrap deadline is installed and actual
GPIO power/output prerequisites pass. It does not grant arbitrary GPIO or
speaker drive. Expiry closes that epoch before the low store; a delayed release
or renewal from that epoch is rejected. No normal release request cancels the
old deadline while an update is pending. Kernel owner loss must take the same
cutoff path, independent of an audio-service reply.

The trusted GPIO166 owner currently holds an entire AP page. Its code accesses
only166, but page granularity places it in the same hardware TCB: kernel AP88
enforcement is not protection from an arbitrarily malicious holder of that
page. Both trusted owners must preserve each other's pin words; PMGR retains
the bank. State this boundary explicitly. No generic GPIO service is needed.

AP88-low disables codec access, so bootstrap needs a separately qualified muted
initialization sequence before feedback can exist. Do not assume generic
TAS2764 reset defaults describe SN012776, or use a low-volume test as protection
proof. The present read-only inventory cannot perform that sequence.

An AP88-low latch is not an immediate250ms physical mute guarantee. TI
SLOS998A sections8.5.1 and8.9.11 distinguish graceful SDZ shutdown, shutdown with
a configured timeout and immediate hard shutdown. The pinned Apple quirk file
contains an immediate `SDZ_MODE=01` setting, but its shutdown-dance quirk is not
enabled by the current `0x3f` mask. All four codecs' admitted SDZ modes and actual
shutdown timing must therefore be qualified before claiming a bounded physical
cutoff. That proof must still hold when the audio owner or its clocks stop.
The cutoff deadline must reserve time for both kernel interrupt latency and
the qualified codec shutdown delay; issuing a low store at250ms is not proof
that physical output stopped by250ms. Measure the worst accepted latency and
reject the safety claim if the actual cutoff is late.

The pinned SN012776 probe is a starting bootstrap reference: release shared
SDZ, wait1–2ms, issue software reset and wait1–2ms before codec configuration.
Its software DAC/unmute state begins false, and ordinary power changes use
software-shutdown/mute values. This supports investigating a no-output startup;
it does not establish that a generic TAS2764 reset image or its timing applies
unchanged to the actual four SN012776s. Keep MCA/ADMAC stopped, prohibit normal
PCM, require actual page/book/mode/gain observations and retain the bootstrap
cutoff throughout that future sequence. Do not enable the opaque shutdown-dance
writes merely because their table also contains an immediate-mode setting.

GPIO retention needs a mechanism contract, not another timestamp. The current
PMGR owner permits only GPIO ReadState; its engine and native writer reject
GPIO EnsureOn. The validated domain is PMGR `0x23b700120`, with no listed parent.
Before any future lease, root must define a fixed force-on/no-off/no-reset
retention path and verify target/actual15, AUTO clear and no parent-off,
reset or disable. Kernel expiry must require no PMGR IPC, I2C or allocation.
The page-granularity PMGR owner stays in the TCB and must not alter that retained
word. No GPIO power transition is added here.

## I2C status investigation

Pinned m1n1 `proxyclient/m1n1/hw/i2c.py` names the observed low status bits:
bit8 is slave TX FIFO empty, bit2 direct clock out and bit1 direct data out.
It also defines SADDR's direct/slave-mode controls and MCNT's master/slave FIFO
counts. The added passive preflight reports SADDR/MCNT raw words to make those
missing conditions observable; it leaves the status refusal unchanged.

Linux's clear path waits for XIP/JAM to clear, then writes back observed SMSTA;
its completion path clears XEN with a one-bit write. OpenBSD's native Apple
driver uses the same status-write patterns. m1n1 instead clears allones. These
are implementation evidence for status acknowledgments, but do not explicitly
specify the low bits' write access or establish that any value is safe in direct
or slave mode. The T8030 QEMU model clears the whole word with W1C semantics;
that emulator is not a hardware specification for hallow's revision6 controller.
No low-bit clear, broader known mask, slave/direct-mode change or initialization
is justified by this investigation alone.

## Muted-init window

The kernel issues a second fixed AP88 capsule, `apple-audio-muted-init`
(scope `0x81120089`). CLAIM starts a lease, and one `BEGIN_MUTED_INIT` raises
AP88 for a 250 ms window. Its deadline is 245.999 ms after the request, which
leaves room for the IRQ, critical-section and tick budgets plus a 2 ms SDZ
allowance. RENEW with feedback for each capture extends it (see above).

A lease retires when its owner is gone, its cut has completed and AP88 reads
low, as long as no pin, clock or timer fault was recorded. Late, malformed or
replayed feedback doesn't count as such a fault. The next claim, a restarted
apple-audio's, then gets a fresh epoch and window.

The kernel timer, REVOKE or owner loss drives AP88 low under the same Gate as
the low-check. QUERY reports:
- the high time;
- the deadline the cut served;
- the cut's start and checked readback times;
- its reason in `reserved[0]`: 1 expired, 2 owner lost, 3 revoke, 4 reset,
  5 fault.

**The window's budget is tight.** Setting up the four amplifiers takes about
133 ms. Sense starts then, and its first 85.3 ms block ends at about 219 ms.
The model's decision and the gain and latch reads bring the first renewal to
about 231 ms, about 15 ms before the deadline.

Keep any other I2C work out of the window. On b6638f55, the headphone codec's
bring-up (about 12 ms) pushed the first renewal past the deadline. It now runs
about 1 s in, after a renewal.

`apple-audio` uses the window only for codec identification. It powers and
inspects both I2C controllers while AP88 is still low, requests the window,
waits 2 ms, re-reads the pins, initializes each controller and reads PAGE,
BOOK, REV_ID and PWR_CTRL from all four amplifiers. NCO, MCA and ADMAC stay
unpowered, so the amplifiers have no serial clock and stay in software
shutdown. It never revokes early: it watches AP88 through its read-only pin
view until the kernel cuts it, which exercises the deadline path on hardware,
and revokes only if AP88 is still high 50 ms after the deadline.

The I2C admission now accepts the measured idle line-state bits `0x106`
(m1n1 STE/DCO/DDO). Linux writes the observed SMSTA word back unchanged
before each transfer, as this transport does; other unnamed bits still refuse.
Build the boot with `dross/aarch64/apple/build-audio-muted-init.py`.

Native89 on hallow: all four amplifiers return REV_ID `0x30` and PWR_CTRL
`0x1a` (mode `0b010`, software shutdown) within 19.2 ms of AP88 going high.
The kernel cut, unrevoked, starts 0.5µs after the deadline and reads AP88 back
low 4.7µs after it. That bounds the latch action, not the amplifiers' physical
shutdown; SDZ timing under playback still needs its own measurement.

## Passive NCO prerequisite

`nco` builds only the four rate words DIV/INC1/INC2/ACCINIT for the fixed J413
nominal900MHz reference. It performs no CTRL/enable, MMIO, PMGR or live update.
Readback returns an exact rational rate and Linux-compatible integer floor;
an unfamiliar DIV bit or unsupported accumulator sign is refused. The result
does not establish a live sample clock, phase, capture timestamp or mute proof.

`tools/check-nco.py` compiles the pinned Linux definitions and actual rate
functions with local-RAM MMIO stubs, then compares their outputs with the real
Rust module. It exercises all divisor states and boundaries and malformed
accumulators. It never runs a device driver on hardware.

```sh
python3 dross/user/apple-audio/tools/check-nco.py \
  --reference target/apple-m2/audio-protection/reference/linux/drivers/clk/clk-apple-nco.c \
  --work target/apple-m2/audio-protection/nco-differential \
  --evidence /absolute/primary/results/audio-nco-differential
```

## Next acceptance sequence

First qualify the independent cutoff and no-output initialization contract;
keep output unavailable meanwhile. Resolve SMSTA semantics and identify all
four codecs in a separately authorized bounded hardware stage. Then provide
the fixed PMGR/NCO/MCA/ADMAC/DART/IRQ graph and scoped DMA retention. Prove zero
TX and complete guarded RX, including ring fault, overrun and clock/sequence
discontinuity. Only after actual sample-clock mapping, gain readbacks and
independent expiry pass may the existing model/guard authorize speaker drive.
Client disconnect and suspend must use the same cutoff and retain backing
until separate ADMAC/DART quiescence proof. Acoustic output/DSP, headphone
routing and AOP microphones have separate acceptance.

Sources are pinned to Asahi Linux
[`6ba0637d`](https://github.com/AsahiLinux/linux/tree/6ba0637d1ed9a2e3639dd3fc9eca6cd0483a6434),
speakersafetyd
[`a87e6da`](https://github.com/AsahiLinux/speakersafetyd/tree/a87e6da5627150edd3ac45c622739c5998ebc3a1),
and m1n1
[`cf37927d`](https://github.com/AsahiLinux/m1n1/tree/cf37927d6bf47c502136e7d2c9e61f946b0b8745).
Exact source hashes, line findings and qualification are retained under primary
`results/apple-m2/20261110-preflight/audio/protection-path-1/`.

## Thermal margin and decision timing

Numbers from the pinned speakersafetyd a87e6da `conf/apple/j413.conf` and its
`types.rs` model; the native adapter starts every session at its worst case
(coil at t_limit).

| | tr_coil | tau_coil | tr_magnet | tau_magnet | Z |
|---|---|---|---|---|---|
| Tweeters | 104.9 °C/W | 1.85 s | 200 °C/W | 70 s | 3.72 Ω |
| Woofers | 32.1 °C/W | 4.70 s | 20.0 °C/W | 66.5 s | 4.00 Ω |

t_limit is 140 °C and t_window 20 °C, so the model limits from 120 °C, with
5 °C of hysteresis. Upstream treats 150 °C (t_limit + t_headroom) as a model
failure.

**Worst drive.** Amplifier level 18.5 dBV and DVC −20 dB at any software volume
give at most −1.5 dBV (0.84 V) for a full-scale sine. A full-scale square has
twice that power, upstream's own peak assumption. That is 0.38 W into a tweeter
and 0.35 W into a woofer. The coil approaches magnet + P·tr_coil with time
constant tau_coil, so it heats at most P·tr_coil/tau_coil:

- tweeters: 21.6 °C/s;
- woofers: 2.4 °C/s;
- magnets: at most 1.1 °C/s.

**Policy.** The owner plays only while the model limits nothing, which means
below 120 °C estimated. On the first decision that asks for any attenuation it
sets every amplifier to DVC mute, and it unmutes when the limits clear. Renewal
goes on while muted.

The earlier rule played until a limit fell below the −20 dB cap. With
upstream's tweeter min_gain of −21.1 dB (0.295 W allowed against 38 W peak),
that is reached only at about 139 °C. Each owner start begins at the
worst-case estimate, so the speakers stay muted for about 3 s while it cools
below 120 °C.

**Decision budget, 100 ms (`feedback::BUDGET_NS`).** A sample is in a block
that ends at most 85.3 ms after it plays. That block's decision may come up to
100 ms later, and the mute takes about 10 ms over I2C. Worst case, the mute
lands 195 ms after the hottest sample: at most +4.2 °C on a tweeter coil above
the 120 °C limit point, so at most 124 °C. The old 20 ms budget gave 115 ms and
+2.5 °C.

The budget changes nothing else:
- The kernel's deadline is fixed from each capture's end: renew at completion
  + 250 ms − 4.001 ms. It is not counted from the decision.
- A late decision only moves the moment the mute can happen.
- Excursion depends on the instantaneous drive. The DVC cap and the
  amplifiers' DC-block settings bound that, not decision timing.

**With no decisions at all** (owner or model stopped), the kernel cuts AP88
246 ms after the last renewed capture ends, plus at most 2 ms SDZ. That is at
most 333 ms after a sample plays: +7.2 °C, so no more than 127 °C from the
120 °C the owner allows while unmuted, still 13 °C below t_limit. The bound
holds even if the owner is wrong about the model, because the kernel enforces
it.

A 64 ms CPU stall at boot (a long kernel call while Wi-Fi mapped DMA on the
owner's CPU) made a decision miss the old 20 ms budget and cut the speakers
until reboot. The budget absorbs such stalls. The stall itself is a kernel bug,
fixed separately.

