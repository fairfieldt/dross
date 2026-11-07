# Native Cedar HDMI HDA probe

`rv-audio` claims only PCI `0701`, `1002:aa68`, class `040300`. It uses the
process's shared `rv_gpu::PciBroker`, sizes and restores firmware-assigned BAR0
with memory decoding disabled, and translates that BAR through delegated PCI
windows. It never allocates a guessed BAR address. PCIe No Snoop Enable is
cleared while it owns coherent DMA and restored afterward. The platform grants
are the same named PCI/MMIO and explicit `resource/dma-physical` capabilities
used by native USB. There is no IOMMU fallback.

The audiod core supplies shared bounded CORB/RIRB codec commands and native HDA
reset/ring handling. The probe masks controller interrupts and uses polling;
it never programs MSI, the DesignWare receiver or a PLIC source. Its one 4 KiB
command allocation remains pinned until all engines are stopped, global reset
is confirmed and PCI bus mastering reads back disabled. Failure preserves pins
when those proofs fail. BAR/config/bridge settings are restored with the audio
function's bus mastering kept off. MMIO uses device fences and coherent rings
use release/acquire ordering on RV64.

The probe reads codec and revision IDs, audio function groups, widget/pin/PCM
capabilities, connection lists, pin sense, and ATI speaker-allocation state.
It enumerates available digital 48 kHz stereo16 routes without enabling any
converter, pin or stream. AMD's older HDMI codecs use vendor sink descriptors
rather than standard ELD. Zero allocation or missing graphics audio setup does
not establish whether the attached sink supports sound. This read-only probe makes
no audible-output claim and writes no AFMT or display registers.

A pure CTA revision3 parser checks a complete extension's checksum, block bounds,
SAD coding/channel/rate/sample-size fields and Basic Audio support. This parser
cannot establish sink support until a real extension has been read. It rejects
unsupported revisions and malformed blocks; unavailable EDID is not interpreted
as a silent sink.

The standalone binary uses the optional stable kernel bootstrap followed by
named platform grants and performs a clean System halt after teardown. A future
supervisor must stop audio before dropping GPU ownership because the shared
broker serializes config transactions but does not reference-count bridge BME.

```
cargo build --release --target riscv64gc-unknown-none-elf -p rv-audio
cargo test -p audiod --lib --target aarch64-apple-darwin
cargo test -p rv-audio --lib --target aarch64-apple-darwin
cargo build --release --target x86_64-unknown-none -p audiod --features native --bins
```

Host tests cover response matching, unsolicited replies, timeout/overrun poison,
producer wrap, malformed command rejection, read-only digital topology, bounded
cycle handling, inherited PCM capabilities, CTA SAD validation and BAR sizing.
These host checks are separate from the physical acceptance recorded below.
The existing x86 analogue output policy and public service protocol are retained.

Register facts follow Intel HDA1.0a, the existing audiod core, upstream Linux
[HDA controller](https://github.com/torvalds/linux/blob/master/sound/hda/controllers/intel.c),
[ATI codec](https://github.com/torvalds/linux/blob/v6.12/sound/pci/hda/patch_hdmi.c),
and [ATI sink descriptor handling](https://github.com/torvalds/linux/blob/v6.12/sound/pci/hda/hda_eld.c).
No Linux driver source is compiled or linked into audiod.

`audiod::native::Controller::play_pcm` also implements a finite private PCM
snapshot using the existing analogue driver's three-entry BDL, 100 ms silent
drain, one-second silent guard and LPIB completion rule. It polls progress with
interrupts disabled, stops RUN before reuse, and leaves all sample/BDL backing
pinned until full controller teardown. `audiod::pcm::tone` generates the bounded
low-amplitude acceptance signal. The shared layout helper keeps x86 descriptors
unchanged.

The playback method is explicitly unsafe until a platform backend has configured
the matching Radeon AFMT/encoder, 48 kHz clocks/N/CTS and stereo audio infoframes,
and the attached sink's validated EDID supports this format. The read-only probe
does not call playback; the separate tone image uses the GPU owner's reversible
DCE4 AFMT/HDMI backend.

The separate `rv-audio-tone` acceptance image uses the GPU owner's retained
HDMI context. It configures AFMT and the HDA route/BDL with RUN clear, prints
`rv-audio-tone: capture ready`, then waits two seconds on a native timer so the
host can start capture. It plays exactly one 12,000-frame/250 ms clip: left
440 Hz, right 660 Hz, peak at most 256/32768 (about -42 dBFS), with 10 ms fade
in/out. There are no automatic playback retries or repeats. The stream deadline
is 1.5 seconds; RUN stops after the clip and silent drain. It then stops/reclaims
HDA before restoring AFMT/DVI and dropping the GPU owner. No keyboard or mouse
is required. The ordinary `rv-audio` image remains a read-only codec probe.

Build this image with the reviewed root `rv-gpu` Framebuffer audio APIs and
`gpud_platform::atom::audio::HdmiAudio` backend:

```
CC_riscv64gc_unknown_none_elf=/opt/homebrew/opt/llvm/bin/clang \
AR_riscv64gc_unknown_none_elf=/opt/homebrew/opt/llvm/bin/llvm-ar \
  cargo build --release --target riscv64gc-unknown-none-elf \
    -p rv-audio --bin rv-audio-tone
```

## Physical acceptance and capture limits

The Unmatched/Cedar read-only probe identified HDA `1002:aa68`, GCAP `1001`,
codec `1002aa01` revision `00100200`, and digital route pin 3 to converter 2.
Controller reset, BME-off verification, DMA reclamation and successful System
halt passed. Evidence: `results/rv64/cedar-20261105/native-audio-1.*`.

One explicit quiet-tone boot reported finite HDA completion of the 12,000-frame
clip, stopped/reclaimed HDA, restored AFMT and DVI mode, and halted successfully. The attached HDMI-to-USB
sink's actual EDID selected **1920x1080 at 148.5 MHz**. At that clock, the source
programs 48 kHz ACR `N=6144, CTS=148500` and DTO0 phase 96000 / module 148500,
wallclock ratio 2; the nominal ratios yield 48 kHz and 24 MHz respectively.
These calculations are not an independent hardware clock measurement.

The tested Image SHA256 was
`13401d69de80a9338403b44240a4fb6020cf1c98cb2c030adbd988804bd98aa8`.
Boot, capture and teardown evidence is archived as
`results/rv64/cedar-20261105/native-audio-tone-1.*`.
The stimulus was exactly one 250 ms clip, source peak at most 256/32768
(about -42 dBFS), with 10 ms fades; there were no automatic repeats.

The digital recording establishes transmission of the generated stereo data:
inside intact 512-frame buffer interiors, fits are near 440 Hz left and 660 Hz
right. The six central buffer interiors explain approximately 99.4–99.7% of
variance at those frequencies with a smooth gain envelope. However, the
recording has phase discontinuities at 512-frame boundaries, matching skipped
whole buffers. A 4096-frame window crossing these discontinuities has a misleading
maximum near 471 Hz. Six seconds of recorded samples took about 21 seconds wall
time, and the non-DC tone interval is far shorter than 250 ms. **Continuous capture
quality is unvalidated, and the loss location is not established**; the WAV alone
cannot assign it to AVFoundation, USB/capture hardware or the native HDMI path.
There is no bit-perfect, precision-rate or audible-quality claim.

The offline audit, exact commands, input hashes, reconstructed source PCM and
numerical fits are preserved in the ignored archive
`results/rv64/audio-offline-20261105/` in the storage worktree. No hardware access
or replay was used for that analysis.

After this happy-path hardware image, source failure handling was hardened:
an unproven HDA stop retains display ownership and suppresses both explicit
rollback and Framebuffer Drop; failed HDMI setup gates packets but retains its
snapshot until HDA quiescence/BME-off permits rollback. Host tests cover these
failure contracts. This documentation update does not claim a new hardware
execution of those corrected failure paths.


## Persistent service acceptance

`rv-audio::service::Service` owns HDA on one native worker and supplies audiod's
INFO/PLAY/CLOSE channel protocol. The native display owner configures and retains
AFMT until HDA stops. This uses the existing native HDA implementation and shared
PCI broker: the Unix gpud process does not currently own the native HDA resources
or the AFMT restoration lifetime. No ALSA device or Linux application audio bridge
is supplied by this change.

Build `rv64/build.sh rv-audio-service-check` for a finite protocol check. It sends
INFO and two separate 24,000-frame 440/660 Hz clips, verifies their replies, stops
the worker, reclaims HDA DMA and restores the display before successful halt.
Client requests are serviced one per session per turn so a busy client cannot
starve STOP. Shutdown waits at most 20 seconds; failure retains display ownership.

Clean source `40ba3db7` passed this check on the Unmatched. The exact-name USB3
Digital Audio recorder captured 432,640 frames without sample-time gaps. A 100 ms
signal window fitted 440.00/660.00 Hz, peaks -42.1733/-42.1735 dBFS, with
99.69% of AC variance explained. These are measured capture values, not a
bit-perfect transmission or precision clock claim. The standalone tone check on
`ceeffc19` independently fitted 440.00/660.00 Hz at about -42.17 dBFS.
Evidence: `results/rv64-followup-1881/` outside Git, including source/build logs,
verified image hashes, UART logs, float32 recordings and offline analysis.

`rv64/capture-usb3.m` resolves only this adapter's saved UID, verifies its exact
name, checks recording authorization and starts a device-specific IOProc. It
never enumerates inputs or opens a default device and fails if the adapter is
absent. The user allowed the macOS permission prompt during this check. Earlier
all-zero recordings cannot be assigned a cause without their authorization state.
