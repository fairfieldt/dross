# Asahi speaker model

The model and J413 profile are from
[AsahiLinux/speakersafetyd](https://github.com/AsahiLinux/speakersafetyd/tree/a87e6da5627150edd3ac45c622739c5998ebc3a1),
revision a87e6da5627150edd3ac45c622739c5998ebc3a1 (version 3.0.0).
The code and configuration are GPL-2.0-only; the upstream license is retained.
The upstream.json manifest pins every consumed file by SHA256.

The preparation step replaces the ALSA Elem/Mixer facade with native model
inputs and staged outputs. It keeps the complete Globals, SpeakerState,
Speaker constructor, thermal recurrence, cooling, hysteresis and gain
calculation as verbatim upstream source. Its manifest records the retained
body's hash. Configuration parsing helpers also remain upstream text.
There is no upstream source download or shared SDK preparation in a Cargo build.

The facade supplies actual owner-reported amplifier gain to the model. It
does not emulate an ALSA device or acknowledge hardware operations. The wrapper
always selects upstream's warm startup assumption, links the same speaker
groups, rounds reductions toward more attenuation, and latches errors and
upstream panics against reuse. This first native profile is 48 kHz, eight
interleaved S16 feedback channels and 4096 frames. The fixed rate is dross's
initial PCM contract; upstream supports other dynamically reported rates.

Protection decisions echo the original capture stamp. Within an owner epoch,
the fixed profile requires contiguous sample intervals of 85,333,333 or
85,333,334 nanoseconds. These boundaries need a validated sample-clock mapping;
IRQ arrival or CPU copy timestamps cannot substitute for that evidence. Missing
coverage requires mute and a fresh epoch/model. The guard accepts stronger
codec-rounded reductions within the actual lower bound; it never permits
rounding toward less protection.

The future capture owner must provide stable completed feedback: copy device
data into an immutable snapshot before creating ordinary Rust slices or
forwarding Memory, and retain each buffer until its consumer is finished.
This model adapter provides neither DMA synchronization nor buffer ownership.
The original daemon loop and its deployment sanity limits, board DSP/high-pass
configuration and codec interlocks remain separate integration requirements.

The host/native qualification uses synthetic feedback and gain metadata.
It establishes execution and model behavior, not speaker protection or output.
Linux uclamp, device discovery, signals, ALSA capture/controls and the main
daemon loop are outside this model adapter.

The separate native owner interlock follows the
[Asahi Linux macaudio driver](https://github.com/AsahiLinux/linux/blob/6ba0637d1ed9a2e3639dd3fc9eca6cd0483a6434/sound/soc/apple/macaudio.c):
the reference uses a 250 ms speaker-lock timeout and checks that the same
owner holds all required controls. The native design binds decisions to
completed feedback and independently acknowledged amplifier/timer commands.
The common audio owner still needs an actual Apple MCA/ADMAC/DART, clock,
I2C and amplifier backend before any speaker can be enabled.
