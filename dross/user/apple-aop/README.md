# Internal microphones (J413)

`apple-aop` owns hallow's always-on processor (AOP) and the three PDM microphones behind it. It follows Asahi Linux's
`drivers/soc/apple/aop.rs` and `sound/soc/apple/aop_audio.rs`: patch the AOP's boot arguments, start it, run RTKit and the AFK
endpoints, then configure the `aop-audio` service (PDM clock, decimator, three channels). Audio arrives as 48 kHz `f32`, three
channels, through channel 1 of the AOP's own ADMAC and DART. None of this shares clocks, power or DMA with the speaker path.

## Who can capture

- The kernel issues the hardware grant (`@hardware/apple-aop`) only to a boot whose `init.conf` names it. Images built without
  `--mic` have no microphone owner at all.
- `apple-aop` registers two broker services. `microphone` is capture; the launcher connects it only for a program whose
  `apps.conf` line lists the `microphone` reach, and no program has it by default. `microphone/state` says how many sessions are
  capturing and never carries audio; the tray uses it for the indicator.
- The microphones are powered (`pwrd`) only while at least one session has sent `CAPTURE_START`, and go back to `idle` when the
  last one stops or its endpoint closes. The DMA ring is zeroed on every stop.

The messages are audiod's version-2 capture protocol, `user/audiod/src/capture.rs`: S16 LE, one channel per microphone.

## Restart

`apple-aop` runs from an init `service` line and can be replaced on a running system (`ship.py --restart apple-aop`).
An AOP that has been halted does not start again, neither from the memory it left nor from its memory as iBoot loaded
it, so a restart never stops it. On init's stop request the owner turns the microphones off and hands the next run the
running RTKit session, every endpoint's rings, the DMA domain and every buffer; the next run carries on without a new
boot. On hallow that takes 24 ms, and a capture through the service works after it
(`results/apple-m2/mic/run-5/result.md`). The capture services' channels and every program's open endpoint go over
too, so no program has to connect again: a session that was capturing carries on, and reads the time the microphones
were off as dropped frames. The Recorder writes those as silence (`aarch64/test-virtio.py recorder` restarts the fake
microphone during a take).

If the owner dies without handing over, the AOP is left running with buffers nobody holds. The next run refuses to
touch it and the microphones stay off until the machine restarts.

## Build and check

```sh
cargo xtask image hallow --out DIR --quake-data DIR_WITH_PAK0 -- \
  --address 192.168.0.206/24 --gateway 192.168.0.1 --mic-check
```

`--mic` starts the service; `--mic-restart-check` also restarts the owner once and measures through the service again. `--mic-check [MS]` also captures MS ms at startup twice, once in the owner and once through a client
view (`mic-service-check`), and logs for each microphone its RMS and peak level and an octave spectrum. It also checks that the
state count goes 0, 1, 0 around the capture, that the state endpoint refuses capture requests, and that a view without the
microphone rule cannot connect. The samples are measured in memory and overwritten; nothing is stored or sent.

Host tests: `cargo test -p apple-aop`, `cargo test -p audiod capture`, `python3 aarch64/apple/test_desktop_mic.py`.
