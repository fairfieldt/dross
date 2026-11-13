# J413 speaker feedback contract

This records pinned source behavior for the next transport and codec work.
The existing model accepts a fixed 48 kHz profile, but no native adapter yet
establishes valid speaker I/V samples or physical codec readbacks. AP88 shutdown
stays low; native high admission remains unavailable. Neither a raw DMA report
nor the already-low timer measurement proves physical mute or 250 ms protection.

## Samples, slots and ordering

The pinned [J413 configuration][config] and [capture helper][helpers] request
eight interleaved signed S16 samples per frame from hardware PCM2. The direct
MCA path admits S16_LE. The model order differs from the DTS codec phandle order:

| Speaker | I2C bus/address | Model I/V channels | Codec I/V byte-slot starts |
| --- | --- | --- | --- |
| Left woofer | 1 / `0x38` | 0 / 1 | 0 / 2 |
| Right woofer | 3 / `0x3b` | 2 / 3 | 4 / 6 |
| Left tweeter | 1 / `0x39` | 4 / 5 | 8 / 10 |
| Right tweeter | 3 / `0x3c` | 6 / 7 | 12 / 14 |

The [board DTS][dts] lists codecs as left woofer, left tweeter, right woofer,
right tweeter. Do not use that enumeration as model lane order. Monitor starts
are byte positions, rather than model channel numbers; the codec idle-mask code
also crops by BCLK ratio divided by eight.

The [model][types] interprets each signed sample as:

```text
current A = sample / 32768.0 * 3.75
voltage V = sample / 32768.0 * 14.0
```

These are source calibration inputs. They do not measure hallow's electrical
full scale, polarity, phase or channel alignment. Amp gain is a separate model
input used for peak-power and minimum-reduction calculations.

The [machine driver][machine] configures sense FE PCM2 with sixteen 16-bit TDM
slots and RX mask `0xffff`. [MCA][mca] uses RXB (`rx2b`, ADMAC11), crops that
mask to eight requested lanes, and selects the attached speaker ports 0/1.
Sense consumes the playback clocks and returns no data while playback is
inactive. The board's zero-idle masks `0xf0f0` and `0x0f0f` form part of this
two-port route.

The source sense format is I2S, IB_IF, gated and clock-consuming. MCA programs
bit-start 1 and the BCLK polarity field; these paths do not set its defined
`LSB_FIRST` bit. The codec monitor helper programs enable bits and slot starts,
not an independent monitor precision field. Codec `TDM_CFG2 RXW` describes
playback input width. It does not prove I/V transmit precision. MCA's DMA
adapter code explicitly leaves some packing semantics unexplained. Actual
packing, edge selection and signed precision therefore remain native acceptance
items.

## Model blocks are not DMA periods

The [daemon][daemon] allocates a 4096-frame read buffer. Its capture helper sets
format, channels, rate and interleaving; it does not set an ALSA hardware period
size. It reads the active playback sample-rate control rather than fixing
48 kHz. Its short-read and wall-clock catchup behavior is not a dross continuity
receipt.

The separate seven-path proposal at
`proposal/apple-m2-audio-transport-20261111`, commit `74f945b6`, uses four 64 KiB
periods: each is 4096 frames × eight S16 lanes, with 256 KiB total backing.
That is a finite CPU transport fixture. Its shape matches the model, but its
period geometry, fixed 48 kHz and nominal 12.288 MHz clock request are dross
choices. It has no native FIFO adapter, actual DMA grant, sample-clock mapping
or feedback-provenance receipt. AP88-low capture must not be called valid I/V.

## Gain units and physical readbacks

The pinned [codec controls][codec] use an amp-gain index `g` with
`gain_millibel = 1100 + 50*g`. J413's machine configuration caps the index at
15: **1850 mB, or 18.5 dBV**, rather than 15 dB. The advertised codec index
range is 0 through 20. `CHNL_0` page 0/register `0x03`, bits 5:1, holds this
index; the configured maximum profile would read back index 15.

The adopted `speaker-safety/src/platform.rs` correctly divides owner millibel
metadata by 100 for model dBV. `ProtectionModel` passes it unchanged from
`OwnerConfig` and checks feedback metadata against it. No conversion defect was
found. The owner types do not themselves establish a physical readback or an
admitted codec range. Existing 1500/1200 mB guard inputs and 2200 mB model inputs
are synthetic fixtures; 2200 mB exceeds the pinned codec's 21 dBV maximum.

A future fixed J413 owner must read the actual byte, decode `(raw >> 1) & 0x1f`,
reject unsupported indices and values above the admitted cap, and supply
`1100 + 50*g` mB for each codec in one epoch. Never substitute the control
index, cached defaults or synthetic fixture values. Record unrelated raw bits.

Digital attenuation uses page 0/register `0x1a`: raw 0 through 200 represents
0 through -100 dB in 0.5 dB steps. Raw 201 is a distinct ALSA mute sentinel,
not a finite -100.5 dB value or physical mute proof. The pinned locked
SN012776 volume policy actually caps control index 1, approximately -100 dB;
its nominal `safe_vol = -20` conversion is commented out.

PWR_CTRL, gain, attenuation and TDM registers are nonvolatile in the codec's
RBTREE regcache. [Component reads][component] enter [regmap's cache-first
path][regmap], so an ALSA control read can return without touching I2C.
Required future observations must be actual bus reads with serialized book/page
state, no cache substitution, raw values, timestamps and epoch binding:

- PWR_CTRL mode bits 2:0: active 0, mute 1, shutdown 2; reject unknown modes.
- Both inverted VSENSE/ISENSE power fields, bits 3/4, independently.
- All four gain and attenuation bytes, monitor enables/slots, rate, edge and
  playback input configuration.
- Actual SDZ behavior/mode if any cutoff timing claim depends on it.

Selecting a codec page/book is itself bus traffic. The current transport RO
grant does not authorize it. Linux selects the SN012776 variant from the DT
compatible; it does not provide a measured silicon-ID receipt.

## Pinned upstream caveats

In `Mixer::new`, the daemon writes ISENSE on but then reads and asserts VSENSE
again. Its control facade does not verify ISENSE. Dross already replaces this
facade with owner metadata; the future owner must confirm both physical fields.
The original daemon also writes the volume-unlock control before its first
feedback block. Host only the extracted model math, with immutable owner-issued
periods and staged attenuation decisions; give it no codec or unlock authority.

The [quirk mask][quirks] is `0x3f`, excluding shutdown-dance bit 7. Its
`0x07 = 0x60` initializer, described as immediate SDZ, and its undocumented
hidden-page shutdown sequence are disabled at this pin. Do not assume that
mode was programmed or silently enable those writes. Linux's reset, mute-ramp
and shutdown sleeps are sequencing, not measured physical timing bounds.

## Native prerequisites

1. Complete the bounded RO transport inventory with fresh stable power and
   AP88-low checks. Skip unpowered blocks and retain read-sensitive exclusions.
   The accepted legacy DT does not prove the newer shared power graph.
2. Qualify a real fixed ADMAC/SID2 kernel ownership contract before allocation.
   Audit all 24 channels, SRAM and other DART streams; preserve inherited roots.
   The first memory stage keeps TX/RX stopped, maps only private pinned RX
   backing and emits readbacks. No descriptor publication or reclaim follows.
3. Prove the playback clock provider, borrowed sense route, actual rate and MCA
   packing. Retain the complete shared PMGR closure without shared resets.
   Enabling MCA2's own NCO merely to satisfy a conservative RO guard is not a
   valid clock plan.
4. Keep native high unavailable until controlled worst-case CPU0 FIQ-masked
   paths and remote cutoff-lock holds are bounded, and codec SDZ propagation is
   qualified. The trusted AP166 GPIO and PMGR whole-page owners remain in this
   boundary. An already-low latch test closes none of these requirements.
5. Admit muted codec bootstrap separately, then establish real mode/gain/monitor
   readbacks and V/I packing, scaling, sign and phase. Zero PCM and low volume
   are not physical mute proofs. Keep DMA backing through reboot until a
   distinct bus-drain/reclaim contract exists.
6. Establish continuous sample boundaries in one validated clock epoch before
   constructing feedback stamps. Gaps, partial reports, overflow, rate/power
   changes and owner/model loss invalidate the epoch. IRQ, copy and model times
   cannot replace sample times or renew protection.

Exact source identities, arithmetic, unchanged-source checks and findings:
`results/apple-m2/20261110-preflight/audio/iv-source-1/`. This was a source-only
review with no new hardware operation or implementation test.

[config]: https://github.com/AsahiLinux/speakersafetyd/blob/a87e6da5627150edd3ac45c622739c5998ebc3a1/conf/apple/j413.conf
[helpers]: https://github.com/AsahiLinux/speakersafetyd/blob/a87e6da5627150edd3ac45c622739c5998ebc3a1/src/helpers.rs#L18-L40
[types]: https://github.com/AsahiLinux/speakersafetyd/blob/a87e6da5627150edd3ac45c622739c5998ebc3a1/src/types.rs
[daemon]: https://github.com/AsahiLinux/speakersafetyd/blob/a87e6da5627150edd3ac45c622739c5998ebc3a1/src/main.rs
[dts]: https://github.com/AsahiLinux/linux/blob/6ba0637d1ed9a2e3639dd3fc9eca6cd0483a6434/arch/arm64/boot/dts/apple/t8112-j413.dts
[machine]: https://github.com/AsahiLinux/linux/blob/6ba0637d1ed9a2e3639dd3fc9eca6cd0483a6434/sound/soc/apple/macaudio.c
[mca]: https://github.com/AsahiLinux/linux/blob/6ba0637d1ed9a2e3639dd3fc9eca6cd0483a6434/sound/soc/apple/mca.c
[codec]: https://github.com/AsahiLinux/linux/blob/6ba0637d1ed9a2e3639dd3fc9eca6cd0483a6434/sound/soc/codecs/tas2764.c
[component]: https://github.com/AsahiLinux/linux/blob/6ba0637d1ed9a2e3639dd3fc9eca6cd0483a6434/sound/soc/soc-component.c#L659-L699
[regmap]: https://github.com/AsahiLinux/linux/blob/6ba0637d1ed9a2e3639dd3fc9eca6cd0483a6434/drivers/base/regmap/regmap.c#L2825-L2855
[quirks]: https://github.com/AsahiLinux/linux/blob/6ba0637d1ed9a2e3639dd3fc9eca6cd0483a6434/sound/soc/codecs/tas2764-quirks.h
