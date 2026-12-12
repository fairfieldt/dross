# Native audio

`audiod` runs the Intel HDA controller and its analogue codec in a native user process. The kernel supplies PCI authority, memory, DMA isolation, interrupts, channels and deadlines. It contains no audio driver or mixer.

The first version plays finite PCM clips: 48,000 frames per second, two channels, signed 16-bit little-endian samples, left then right. A clip holds at most 48,000 frames. One channel endpoint grants exclusive use of the output. There is no global device path or implicit discovery authority.

Implemented:

- Intel HDA reset, CORB/RIRB codec commands, widget and connection discovery, stereo DAC routing, PCM capability checks, power control, pin control and amplifier setup.
- Private DMA buffers, a three-entry buffer list, MSI completion and bounded stream stop. Clients never get the controller's DMA memory.
- Speaker/headphone selection before playback. The Mac Pro6,1 CS4208 setup includes the board's inverted headphone sense and GPIO 0 speaker enable. These details are gated by codec/subsystem IDs.
- A strict native message protocol and an isolated test client/supervisor.

The controller is selected from Intel PCI audio functions. The two D700 HDMI audio functions are left alone. Codec routes are discovered at boot; CS4208 widget numbers are used only for the vendor setup described in [PROVENANCE.md](PROVENANCE.md).

## Messages and ownership

This is a bringup protocol, not the proposed common public service framing in `API-DESIGN.md`. The protocol is defined in `src/lib.rs`. Every request is exactly 32 bytes, little-endian:

| Offset | Field |
| --- | --- |
| 0 | Version, u32: 1 |
| 4 | Operation, u32: PLAY=1, CLOSE=2, INFO=3 |
| 8 | Request ID, u64 |
| 16 | Absolute monotonic deadline in nanoseconds, u64 |
| 24 | Frame count, u32; zero for INFO/CLOSE |
| 28 | Reserved, u32: zero |

PLAY moves exactly one Memory handle. PCM starts at byte0; the object must cover the page-rounded sample length. Read/map/transfer rights are sufficient. Finish all writes before sending the request. The service maps the object read-only, copies it into private DMA memory, and immediately unmaps and closes the received handle. Later client writes cannot change active playback. The copy uses volatile byte reads without creating ordinary Rust references to externally mutable input. The private copy stays stable during DMA. A client that writes during the copy can produce an inconsistent mixture of old and new samples. Arbitrary PCM bytes are still bounded data: they do not select lengths, pointers or controller operations. This is a snapshot operation, not an atomic read of concurrently modified memory.

Each endpoint accepts one outstanding request. There is no Cancel request or early BufferReleased event. The input is released before playback starts, but the client only learns that at the terminal reply. Closing its endpoint does not immediately cancel accepted playback; the deadline and bounded stop still apply. The reply repeats the request ID and reports the native status, completed frame count and fixed format. On success, playback has stopped. A timeout stops the stream before replying, returns TimedOut and reports zero completed frames; some samples may already have been heard. Invalid messages release their transferred handles. Missing/extra handles, zero/oversized clips and malformed reserved fields fail. INFO returns the format. CLOSE stops the controller, removes DMA mappings, closes interrupts and ends the service.

A deadline must be in the next two seconds. PCI reply waits have a one-second timeout after request serialization; this is not a caller-wide deadline. A lost reply closes and poisons the session, including RELEASE. Timeout does not undo an operation that was already sent. Uncertain DMA remains quarantined until pcid has stopped bus mastering and retired the domain. Codec commands and controller state changes each have a 100 ms bound; codec setup also has a five-second overall limit. A playback deadline includes preparation and the 100 ms silent drain after the clip. Cleanup may need a further 100 ms to confirm that RUN is clear. Silence follows the drain as a guard against immediate ring wrap. This finite-clip API deliberately leaves a gap between requests; continuous low-latency streams and a mixer are future work.

If a codec command loses its reply or DMA stop cannot be confirmed, the driver ends the session instead of reusing ambiguous controller state. It retains the DMA mappings until process teardown. `pcid` owns the domain and disables bus mastering/MSI before dropping it when the client disconnects. A client sees PeerClosed for this fatal failure. There is no automatic replay after a timed-out request.

## Starting a service

The supervisor must provision a `pci` channel to pcid and a `service` channel to the client. Standard init already does this for a native line:

```
channel audio
native audiod @audio=service
native my-audio-client @audio=audio
```

Package the audiod and client modules explicitly. A process launched later through SSH does not acquire PCI authority by knowing the controller's address. The ordinary build, default init configuration and live netboot files are unchanged by the audio work.

## Validation

Run from the repository root:

```
python3 dross/user/audiod/test-qemu.py
python3 dross/user/audiod/test-qemu.py --out dross/target/audio-qemu-smp1 --smp 1
```

The runner uses the tested kernel/pcid/loader snapshot in `dross/target/hardware-memory-final-esp`, builds the new native audio programs and bundled loader, and writes a separate ESP under its output directory. `--esp` selects another tested snapshot. It does not change the standard ESP or netboot selection.

Checks include a lost PCI reply that closes and poisons cloned connections, strict messages, connection-list range expansion, missing handles, an undersized object, an already expired request, an active DMA playback timeout followed by successful reuse, two successful clips, MSI completions, and explicit DMA/interrupt teardown. QEMU writes a WAV. The runner requires both complete clips to appear byte-for-byte in the capture, in order, and checks the left 440 Hz/right 660 Hz signals and level. QEMU's debug-exit bypasses its WAV header cleanup, so the runner finalizes only the two length fields; captured PCM stays unchanged. Logs, command arguments, WAV, metrics, manifest and the self-contained `BOOTX64.EFI` are in the output directory. The same bundled artifact is booted by QEMU and is ready for a later physical acceptance boot.

Validated in QEMU 11.1, Intel HDA 2668, codec 1af40012, SMP 1 and SMP 4. The captured clips contain all 12,000 and 24,000 submitted frames exactly. This proves the emulated controller/DMA/IRQ/IPC path. It does not prove the Mac's analogue amplifier routing or audible physical output.

The prior Linux logs identify INDITE's onboard controller as 00:1b.0 (8086:1d20) and the codec as CS4208. The driver still reads its identity and graph at runtime. Physical controller acceptance passed on enlight (MacPro6,1, 24 CPUs), with Intel 8086:1d20 and CS4208 codec 10134208/subsystem 106b7800. The client exercised an active playback timeout, successful reuse for 12,000 and 24,000 frames, four MSI completions and explicit DMA/interrupt teardown. The final IOC arrived before LPIB reached the silent-drain boundary; a bounded timer recheck observed completion without another interrupt. The prior interrupt-only wait timed out on the same machine. The exact logs, tested patch, EFI images and manifests are archived in `results/dross/enlight-audio-20261103` and `results/dross/enlight-audio-fix-20261103`. QEMU SMP 1/SMP 4 exact-PCM capture also passed after this correction. This proves the physical controller/codec command, DMA, interrupt and completion path. Audible output has not been captured or heard, and headphone switching has not been tested. The dedicated hardware image was selected for a one-time boot and returned to Linux.

Remaining: audible CS4208 output and headphone switching, continuous queued streams with cancellation, volume/mixing policy, device change events, Doom sound integration, recording, resampling, hotplug and HDMI audio.

## The ALi M5451 (Sony VAIO PCG-C1MSX)

On i586 audiod is the VAIO's sound: the ALi M5451 (PCI 10b9:5451) and the AC'97 codec on its primary link, which drive the
speakers, the headphone jack and the built-in microphone. It is the same service as on the other machines: it registers
`audio` through the broker (`src/provider.rs`), so programs open streams as they do on hallow and five; `microphone` and
`microphone/state` (`src/capture.rs`), which the Recorder and the tray use; and the `control` endpoint settingsd's volume
uses (`volume`). The pieces:

- `src/ac97.rs`: the AC'97 2.3 codec through any link: reset and the ready wait, the vendor ID (read, not assumed), the
  master and headphone volumes' resolution, the volume curve applied in the codec in 1.5 dB steps (master first, the PCM
  output for what it can't reach), mute, and the ADC and microphone powered only while something records.
- `src/m5451.rs`: the controller behind a `Bus` (ports, configuration space, DMA memory): the AC-link reset, the codec's
  command handshake, two looping rings (channel 0 plays, channel 31 records, 4,096 frames each at 48 kHz, an interrupt
  every half ring), filling 64 ms ahead, silence where nothing was written, underruns found and restarted, and a stop
  that turns every channel and bus mastering off and proves the rings still before the memory goes back.
- `src/m5451/model.rs` and `tests.rs`: a register-level model of the controller and codec on the host: the link that only
  comes up after the reset pulse, a busy codec, the stimer, rings that move by elapsed time, interrupts on the shared
  line, a channel that won't stop. `cargo test -p audiod` runs them.
- `src/m5451/service.rs`: the service loop (x86 only). pcid gives the function; the rings are physical memory
  (`@resource/dma-physical`, below 2 GiB for the controller's 31 bits); the interrupt is the shared line 9. A stop request
  ends with bus mastering off and proven; a restart (`initctl restart audiod`) hands over the volume and the microphone's
  endpoints, so a recording program sees dropped frames, not a closed microphone.

Without an M5451 (vaio-vm, QEMU's pc) audiod says `no ALi M5451`, closes `control` so settingsd has no volume to set, and
waits for its stop: programs run silent and the Recorder reports no microphone.

`test-m5451-qemu.py HOST DIR` boots the 32-bit kernel in QEMU on HOST (i586/run-remote.sh; never on a Mac) in two
cases: `absent`, audiod's VAIO line on a machine without an M5451, through a restart, with its memory; and `codec`,
the AC'97 layer through pcid against QEMU's AC97 device (`src/bin/ac97-check.rs`: an ICH with a SigmaTel STAC9700's
registers, which maps them straight onto ports, so the M5451's link isn't in it). `ACCEL=tcg CPU=pentium` runs them on
QEMU's own Pentium.

What only the machine can show: the codec's vendor ID and its volume steps, that the AC-link comes up without the
south-bridge writes Linux makes on revision 02 (below), the speakers and the headphone jack switching, how loud the
built-in microphone is with its +20 dB boost, and interrupts arriving on line 9.

Linux also writes the M1533's register 0x7c (a pulse on bit 27) and 0x59 (bit 7), and the M7101's 0xb8 (bit 5), when it
starts a revision-02 M5451. audiod doesn't: no driver writes the ISA bridge on the VAIO (`vaio/HARDWARE.md`). If the link
never comes up on the machine, these are the first suspects; the log line after the reset gives SCTRL and link control.

## Protected Apple speaker interlock

`protection` is a driver-side `no_std` policy foundation. It enables no hardware
and adds no service messages, amplifier access or DMA ownership. There is no
Apple audio backend yet; its tests prove policy and acknowledgment handling,
not physical speaker safety. The existing HDA service is unchanged.

The first profile is J413, 48 kHz, eight interleaved S16 feedback channels and
4096 complete frames. The owner supplies actual four-amplifier gain metadata
and minimum representable attenuations from codec controls. These are fixed for
an epoch; changing them requires a new owner-authorized epoch. The model echoes
the entire `FeedbackStamp` and supplies four signed milliBel reductions. A
reduction below a codec's minimum is rejected with a mute request; it is never
clamped upward to weaker protection. Shape, complete sample count, sequence,
capture interval, freshness and original metadata are checked before admission.
Capture times are sample-interval boundaries from one owner-validated sample
clock epoch. Each block must span exactly 85,333,333 or 85,333,334 ns, and the next
block must start at the previous block's end. IRQ/copy times do not meet this
contract. Gaps, overlaps or other durations require mute and a fresh epoch/model
warm start. A future Apple backend must prove the clock mapping before admission.

The guard initially requests mute. Output is eligible only after actual mute
readback and a complete attenuation readback plus matching independent timer-arm
acknowledgment. A healthy update can keep the previous proven lease while its
new command is pending, through the original deadline only. The new deadline is
always capture completion plus 250 ms. The driver must read back all four gains
before arming a later timer; an enqueue, repeated model result or daemon heartbeat
cannot renew the lease. Every data/control entry checks expiry, and the driver's
independent timer callback must also check it without model-daemon progress.
Each actual gain must be at least the owner's codec minimum, no greater than
the corresponding required reduction, and nonpositive. Thus a codec can round
toward stronger attenuation, while rounding toward weaker protection fails.
The command and timer identity/timing checks remain exact; the guard does not
guess a hardware step or invent a quantizer.

Failure, timeout, disconnect or suspend immediately blocks output and requests
mute. Quiescence requires all four actual mute readbacks; pending or failed mute
retains uncertainty. Recovery requires a fresh owner epoch, fresh feedback and
new proofs. Suspend invalidates prior command generations. A stale acknowledgment
cannot authorize a replacement command. The interlock never stops DMA or frees
device backing, including on Drop. The trusted adapter must implement actual
readback and independent enforcement; ordinary applications receive no such
authority through this library.

The 250 ms lock-expiry fact and independent timeout work are from
[Asahi Linux macaudio.c](https://github.com/AsahiLinux/linux/blob/6ba0637d1ed9a2e3639dd3fc9eca6cd0483a6434/sound/soc/apple/macaudio.c#L60),
especially `macaudio_vlimit_update`, `macaudio_vlimit_timeout_work` and
`macaudio_slk_put`. Linux restores its protected volume limit on lock loss; the
dross failure policy requests mute. J413 feedback shape comes from
[speakersafetyd j413.conf](https://github.com/AsahiLinux/speakersafetyd/blob/a87e6da5627150edd3ac45c622739c5998ebc3a1/conf/apple/j413.conf)
and its S16 capture setup. Upstream reads the actual sample rate dynamically;
48 kHz is this initial native contract. This module is new MIT-licensed Rust,
compatible with GPL-2.0, and contains no copied Linux implementation or thermal
model. Reference hashes and scoped qualification are archived under
`results/apple-m2/20261110-preflight/audio/` in the primary checkout.
The bounded stronger-readback rule follows the stepped
[TAS2764 speaker volume control](https://github.com/AsahiLinux/linux/blob/6ba0637d1ed9a2e3639dd3fc9eca6cd0483a6434/sound/soc/codecs/tas2764.c#L863)
and speakersafetyd's
[floor conversion](https://github.com/AsahiLinux/speakersafetyd/blob/a87e6da5627150edd3ac45c622739c5998ebc3a1/src/helpers.rs#L194).

### Proposed OnePlus 6 voice-command input (not a live endpoint)

Do not grant the launcher the general `capture` endpoint: it can return PCM.
Instead give the local recognizer a private, single-source session. The user
selects either the built-in microphone or the paired headset. If the selected
source is unavailable or disconnects, end the session; never try the other
source. Pairing and connecting the headset's control channel must not start it.

Before either route is enabled, its owner must verify the previous route is
fully off, display `Microphone on`, and arm a cutoff that still works if the
recognizer dies. The phone's built-in PCM requires conversion from 48 to
16 kHz; the headset route supplies 16 kHz mono. Only the recognizer sees these
samples, in bounded memory with no file, USB or network sink. Expiry, loss
of the indicator, disconnect and cancellation all stop the route. Erase PCM,
verify that DMA, DSP and the selected input are off, and only then release the
indicator. Failure latches the session closed to further commands.

The launcher's sole input is a fixed command event for the current session,
not PCM, recognized text or a shell command. A successful recognition may
open `/dev/open/browser` only after verified shutdown. Today only a file-replay
adapter exercises this sequence; it does not provide physical cutoff or off
verification. See the [microphone qualification gates](../../phone/plans/microphones.md).
