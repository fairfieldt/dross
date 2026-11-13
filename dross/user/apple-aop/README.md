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

## Build and check

```sh
cargo xtask image hallow --out DIR --quake-data DIR_WITH_PAK0 -- \
  --address 192.168.0.206/24 --gateway 192.168.0.1 --mic-check
```

`--mic` starts the service. `--mic-check [MS]` also captures MS ms at startup twice, once in the owner and once through a client
view (`mic-service-check`), and logs for each microphone its RMS and peak level and an octave spectrum. It also checks that the
state count goes 0, 1, 0 around the capture, that the state endpoint refuses capture requests, and that a view without the
microphone rule cannot connect. The samples are measured in memory and overwritten; nothing is stored or sent.

Host tests: `cargo test -p apple-aop`, `cargo test -p audiod capture`, `python3 aarch64/apple/test_desktop_mic.py`.
