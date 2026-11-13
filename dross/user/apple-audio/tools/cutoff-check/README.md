# Audio cutoff qualification

The host model imports the production state-machine, admission, low-only and
native-actuator modules. Its clock, CPU and timer linkage are stubs. It checks
state transitions and failure handling; it does not measure kernel latency,
interrupt masking, native GPIO behavior or physical speaker mute.

Run the existing 42 model tests from this checkout:

```sh
cargo test --offline --locked \
  --manifest-path dross/user/apple-audio/tools/cutoff-check/model/Cargo.toml \
  --target-dir target/apple-m2/audio-cutoff-model
```

`epoch-negative.patch` preserves the rejected admission body. In an isolated
copy of the modules, apply it to `admission.rs` and run the admission tests.
The stale public epoch, PENDING claim and dying-owner/current-epoch cases must
fail. Keep this control separate from the production source.

`check-cpu.py` builds the actual capability/syscall/close/death wrappers and
CPU0 generic-timer callback on a four-core ARM64 QEMU guest. It requires a
source manifest naming the checkout and all frozen build inputs. Its RAM
actuator is gated by the explicit kernel fixture feature and refuses Apple
boards. See the companion
[already-low checker](../cutoff-low-check/README.md) for the native diagnostic.

The reviewed integration evidence and exact commands are under
`results/apple-m2/20261110-preflight/audio/cutoff-integration-2/` in the primary
checkout. Native high authority remains unavailable; model or RAM-fixture
success does not admit protected playback.
