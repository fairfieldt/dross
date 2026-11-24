# Native media helpers

`build.py` compiles the authenticated upstream MediaServer, AudioServer and
VideoDecoderServer sources, including their original `main.cpp` argument parsers.
The Rust package `service/` supplies native startup capabilities and builds:

- `oscar-ladybird-media-server`
- `oscar-ladybird-audio-server`
- `oscar-ladybird-video-decoder`

Each helper runs its original event loop on an 8 MiB native thread. Its startup
IPC channel is an explicitly granted channel. AudioServer receives a fresh,
audio-only Directory view when the browser has one. A microphone endpoint is
transferred only when the browser already holds an explicit capture grant.
The upstream per-page capture and playback-group authorization remains in place.

`AudioDross.cpp` connects platform streams to audiod through `service/src/audio.rs`.
Playback converts float samples to native 48 kHz stereo S16, honors queue
backpressure, retries the same samples when full, and uses the existing audiod
bounded reconnect policy across provider restarts. Drain queries the real stream
queue; discard closes that stream before subsequent playback opens another.
Stream gain is applied to PCM. Capture converts the granted device's S16 samples
to float and reports the actual device format. Device enumeration does not start
capture. Revocation ends the recording and reports it on the creating event loop.

Build the C++ manifests with the matching architecture's dependency manifests:

```sh
python3 media-services/build.py --arch ARCH --source target/upstream --out target \
  --gc-build GC --ipc-build IPC --js-build JS --clients-build CLIENTS \
  --media-build MEDIA --web-build target/web/ARCH
python3 runtime-js/build.py --prepared --arch ARCH --package media-services --out EVIDENCE
```

The C++ manifests are `target/{media,audio,video-decoder}/ARCH/build.json`.
The separate `target/media/build.json` (or cross-architecture equivalent) is the
library dependency, not a service manifest. The Rust executables are under
`target/runtime-js/cargo/ARCH-unknown-dross/release/`.

`--package media-probe` builds the combined VM acceptance program. Its fixture
uses the production Directory broker, audiod mixer and capture engine over real
native channels, with deterministic samples replacing hardware DMA. It checks
PCM, volume, drain, discard, microphone revocation, then launches the actual
helpers and checks exact WAV samples, authorized shared-ring playback, separate
VP9 decoding into shared pixels, EOF and process restart. This fixture measures
native protocol behavior; it does not claim a physical speaker or microphone test.
With a delegated filesystem it also verifies atomic private-directory modes,
creation masks and path confinement.

Pass the three helper images as the `ladybird-media-server-image`,
`ladybird-audio-server-image` and `ladybird-video-decoder-image` grants to
`toolchain/test-vm.py` or `toolchain/test-cross-vm.py`. The success marker starts
with `ladybird-media: native playback/capture`. Evidence is kept in the primary
checkout's `results/ladybird/full-native/`.
