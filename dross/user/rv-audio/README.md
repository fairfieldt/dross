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
not establish whether the attached sink supports sound. The current test makes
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
These checks and cross-builds do not establish physical controller compatibility.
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
and the attached sink's validated EDID supports this format. The current probe
does not call playback, and no AFMT setup or audible-output claim is present.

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

Controller progress and packet readback do not establish audible HDMI output.
Physical capture/FFT of this exact quiet clip is the remaining acceptance check.
