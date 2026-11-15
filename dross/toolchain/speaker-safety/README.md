# Native speaker model

This adapter reuses Asahi's J413 speaker thermal model in native dross code.
It takes owner-reported amplifier gains and completed V/I feedback, and
returns four gain reductions. It has no device, audio output or volume-unlock
authority. See [PROVENANCE.md](PROVENANCE.md) for the pin and exact adaptations.

The full Linux daemon cannot run unchanged against the current audio service:
it needs ALSA capture, locked mixer controls, dB conversions and driver watchdog
interlocks. The reusable model is now independent of those Linux interfaces.
The existing audio service retains its client contract and hardware ownership.

`cargo xtask image hallow` builds the model for every image with `build-native.py`: it fetches the pinned
commit into `dross/target/apple-m2/speakersafetyd` once per tree, and the build checks each input file against
`upstream.json`'s SHA-256. Run it alone to build only the model; it prints the ELF's path.

For the host tests and the CPU qualification, prepare the pinned source in this checkout's disposable build directory:

    git clone https://github.com/AsahiLinux/speakersafetyd.git target/apple-m2/audio/reference/speakersafetyd
    git -C target/apple-m2/audio/reference/speakersafetyd checkout --detach a87e6da5627150edd3ac45c622739c5998ebc3a1
    export DROSS_SPEAKERSAFETYD_SOURCE="$PWD/target/apple-m2/audio/reference/speakersafetyd"
    cargo test --locked --manifest-path dross/toolchain/speaker-safety/Cargo.toml \
      --target aarch64-apple-darwin --target-dir target/apple-m2/audio/model-cargo --lib

Use the existing qualified native SDK read-only. The CPU qualification takes
explicit kernel/init inputs and writes a private bundle with no audio, network
or GPU hardware grants:

    python3 dross/toolchain/speaker-safety/qualify.py \
      --source "$DROSS_SPEAKERSAFETYD_SOURCE" \
      --sdk "$PWD/target/apple-m2/mesa-integration/sdk" \
      --work target/apple-m2/audio \
      --kernel target/apple-m2/gpu-native-cargo/aarch64-unknown-none-softfloat/release/dross \
      --init target/apple-m2/gpu-native-cargo/aarch64-unknown-none/release/init \
      --evidence /absolute/primary/results/apple-m2/20261110-preflight/audio/model-qualification

The checked carrier exercises conservative warm startup, V/I heating, linked
speaker gains, cooling and malformed-block failure. Host tests also check
upstream's negative-power panic and prevent reuse after a caught panic.
The production owner must additionally verify feedback identity/freshness,
actual codec bounds, complete gain readback and the independent timer.
No physical speaker has been enabled or tested by this adapter.
