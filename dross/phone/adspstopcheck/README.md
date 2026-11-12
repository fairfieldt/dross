# Finite ADSP shutdown check

`phone-adsp-stopcheck` acquires the real ADSP power lease with120, then makes
the fixed128 `ADSP_PREPARE` call using that lease and its separate authority.
Success requires an actual issued PAS1 Shutdown transport0/result0 and guarded
opaque-session publication. The program accepts no firmware, physical address,
PAS number, memory, IRQ, mailbox message or timer. It does not start ADSP.

The kernel retains the same nonrenewable lifecycle ticket, process and power
owners until reset. The checker closes only its handles. A refusal emits a
bounded allocation-free direct diagnostic and parks for finite recovery.

The explicit qualification configuration is:

```text
check-timeout 25000
native-check phone-adsp-stopcheck 0 @resource/qcom-adsp-power=resource/qcom-adsp-power @resource/qcom-adsp-prepare=resource/qcom-adsp-prepare
sleep 5000
reboot
```

CPU qualification, from the task worktree:

```sh
python3 driver/qcom-audio/tools/check-adsp-stop.py \
  --out dross/target/phone-graphics/audio/stop-models \
  --dtb dross/target/phone-bringup/dross-enchilada.dtb \
  --reference dross/target/phone-graphics/audio/reference
cargo build --locked --release \
  --manifest-path dross/phone/adspstopcheck/Cargo.toml \
  --target aarch64-unknown-none \
  --target-dir dross/target/phone-graphics/audio/stop-checker
```

Actual host source tests use synthetic power/guard/SMC decisions and the real
serialization gate. They install no native provider. The non-test A64 backend
also compiles against refusal-only native boundaries. These checks establish
source behavior, not physical shutdown. Hardware use requires the parent's
reviewed immutable kernel/checker/config manifest and fresh boot entropy.
