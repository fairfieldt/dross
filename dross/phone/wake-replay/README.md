# OnePlus 6: awake “Hey Oscar” replay

This standalone test feeds **files**, not microphone input, to a PocketSphinx keyphrase decoder running on the application CPU. Each accepted utterance drives the real `audiod::wake::Policy` and its fixed-size metadata encoding. There is no service publication, live listener, assistant service, phone image install or suspend operation. The decoder and bundled English acoustic model are from [PocketSphinx 5.1.1](https://github.com/cmusphinx/pocketsphinx/tree/511126b492dcb267cf30d49d631946d7b61a9530); the build pins the source digest and keeps the code and model license notices in the temporary bundle. It uses neither Qualcomm nor Google model data.

## Reproduce

On the USB host use Python 3.12+, CMake, Ninja, Zig, a C compiler, Rust with `aarch64-unknown-linux-musl`, macOS `say` with Samantha and Daniel, and FFmpeg. From the repo root:

```sh
D=dross/phone/wake-replay
python3 "$D/build.py" phone
python3 "$D/fixtures.py" target/wake-replay/phone/bundle
# Under your active OnePlus 6 lease, on its USB host:
gpuq --on oneplus6 run "$TICKET" -- python3 "$D/run-oneplus6.py"
```

`build.py host` makes a host-native version; give its bundle the same PCM fixtures and run `./wake-replay` from that directory. Both binaries use a fixed phrase, threshold and dictionary. Audio is 16 kHz mono, signed 16-bit little-endian; each file is bounded to 0.1–8 seconds. There is one decision per file, not continuous detection. Repeated trials use fresh decoder and policy sessions. The phone runner pins the A6003 serial, verifies each extracted file against its host SHA-256, runs from a temporary directory and removes it on shell exit.

## Observed result

On enchilada, the bare phrase and the phrase followed by a question (Samantha) each produced one event. Daniel saying the same phrase **was missed**. “Hey Oliver”, “Hey Austin”, “Oscar” alone, unrelated speech and silence produced none. The host agreed on all eight. The phone rejected a missing model and a truncated fixture without an event. See `results/wake-word-2235/{oneplus6-phrase-replay-verified,host-phrase-replay}.log`. The fixture set is a smoke test, not a false-wake rate or an accuracy benchmark. The test times include model loading and processing a complete utterance; they are not live detection latency or battery measurements.

Replay now uses `audiod::wake_guard::Owner`. A file-only adapter exercises the same start order, two-second session limit and confirmed teardown that a hardware adapter must implement. Its indicator and off checks are in-memory test state, not screen or codec observations. On the OnePlus 6 the guarded replay produced the same eight decisions, and the missing-model and truncated-input controls still failed closed (`results/wake-word-2235/wake-guard-oneplus6-replay.log`).

## Fixed browser command

From the bundle directory, `./wake-replay --check-browser < utterance.pcm` tests the complete command without launching anything (0: recognized, 3: rejected, other nonzero: error). `--open-browser` uses the same check, then opens the launcher's synchronous `/dev/open/browser` endpoint, only after the replay session has stopped. Missing launcher or failed launch is an error, not a successful action. The full phrase is matched as one acoustic segment, with or without an intervening silence phone. This avoids joining two independent hits across words like “do not”. The runner checks negations, reversed order and partial phrases. These synthetic tests say nothing about the phone or headset microphone; neither is opened.

## Command-to-window test without a phone

`verify-window-vm.py --image PHONE.img --fixtures PHONE_BUNDLE --browser ARM64_BROWSER --out NEW_DIR --rate 16000`
uses a synthetic command in a fresh AArch64 Oscar VM. Repeat with another fresh directory and `--rate 48000`.
The kernel, Unix personality, launcher, catalog, fonts and resource service come from the phone image. Virtio
replaces the physical devices. The VM has a read-only synthetic disk, no audio backend, no host forwarding and
no external network. It first rejects a negation, then opens `/dev/open/browser`, and checks the launcher's
request, the recognizer's acknowledgement, the Browser process's own nonzero frame count, and clean shutdown.
Build the fixture bundle with `build.py phone` and `fixtures.py` first. The test uses FFmpeg on a fixture file
only for the 48 kHz case. Neither case tests microphone hardware, the physical display or radio pairing.

The recognizer takes 16 kHz S16LE by default. `--check-browser --pcm-48k` and `--open-browser --pcm-48k`
exercise the built-in input's format: low-pass filter before 3:1 decimation, maintaining phase across 20 ms
or shorter blocks. The HFP ASM format is already 16 kHz and passes through unchanged. A stream owner must
bind the format to the authorized source; the converter never opens an input or retries on the other route.

On the physical 6, the installed build returned ENOENT even with both Browser binaries present.
The matching saved image (`f519d592b`, bundle epoch `1794770246`) predates the `/dev/open/`
Unix route. Adding only another app file or a catalog entry cannot supply that route.

For the **uninstalled** finite image, `prepare_browser_check.py --image BASE.img --record phone.json
--fixtures PHONE_BUNDLE --out NEW_DIR` embeds the recognizer, two synthetic utterances and a once-only
check in the RAM root. It removes the SSH server and relay, requires the existing filesystem to report
ready and leaves the finite return and read-only disk policy in place. Nothing has to be staged or
triggered over SSH. Qualify this check in `verify-window-vm.py` without `--fixtures` so it exercises
what the image actually carries. For a saved, non-rejoined physical console, `../browser-probe.py`
checks the epoch and finite guard, the image's check ID, the negative, the launcher's single fresh
open, the positive acknowledgement and a fresh Browser frame. Neither tool operates the phone.
