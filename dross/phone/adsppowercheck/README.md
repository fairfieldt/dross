# Finite ADSP power checks

Two separate programs exercise fixed kernel profile6 through existing syscall 151 (`PLATFORM_POWER_ACQUIRE`):

- `phone-adsp-powercheck`: acquire and reverify the actual ADSP power lease.
- `phone-adsp-power-coexist-check`: acquire MSS power, then ADSP power, then
  reverify both retained client-specific receipts.

Neither program accepts firmware, physical addresses, mailbox strings, DMA,
DSP registers, PAS commands or caller-selected power values. The kernel keeps
all acknowledged or uncertain power custody until reset. A refusal emits a
bounded allocation-free diagnostic and parks for the finite boot watchdog.

Explicit init configurations are required; native launch does not implicitly
forward init's resource handles:

```text
check-timeout 25000
native-check phone-adsp-powercheck 0 @resource/qcom-adsp-power=resource/qcom-adsp-power
sleep 5000
reboot
```

The separate coexistence configuration forwards only the two power authorities:

```text
check-timeout 25000
native-check phone-adsp-power-coexist-check 0 @resource/qcom-mss-power=resource/qcom-mss-power @resource/qcom-adsp-power=resource/qcom-adsp-power
sleep 5000
reboot
```

The fixed ADSP profile holds the real five-second operation guard across the
single shared AOP transport and both response-required RPMh batches. Modem and
ADSP have distinct actual ACK generations. A modem completion cannot satisfy
an ADSP request; a later client uses the existing channel without resetting it.
Shared uncertainty invalidates both receipts. The independent whole-boot
watchdog remains armed; these checks do not qualify a long-lived service.

This stage makes no ADSP17300000, PAS1, DSP reservation, SMEM, firmware or IRQ
operation. Success is a power receipt, not DSP startup or audio readiness.

```sh
cargo build --release --manifest-path dross/phone/adsppowercheck/Cargo.toml \
  --target aarch64-unknown-none \
  --target-dir dross/target/phone-graphics/audio/adsp-power-checks
cargo test --manifest-path driver/qcom-mss/Cargo.toml --lib \
  --target-dir dross/target/phone-graphics/audio/aop-host
python3 driver/qcom-audio/tools/check-adsp-power.py \
  --out dross/target/phone-graphics/audio/aop-kernel-host \
  --dtb dross/target/phone-bringup/dross-enchilada.dtb
python3 driver/qcom-mss/tools/check-qmp.py \
  --reference dross/target/phone-graphics/audio/reference/qmp \
  --pil-source dross/target/phone-graphics/audio/reference/r11/peripheral-loader.c \
  --out dross/target/phone-graphics/audio/aop-c-oracle
python3 dross/user/qcom-platform/tools/check-kernel-power.py \
  --out dross/target/phone-graphics/audio/power-central-host \
  --power-source dross/kernel/src/platform/aarch64/qcom_power.rs \
  --dtb dross/target/phone-bringup/dross-enchilada.dtb
```

The host models execute the actual broker/adapter/parser/RSC/ledger code with
synthetic registers and guard decisions, without installing a native provider.
The C oracle compiles original pinned R11 descriptor/init/notify/send routines.
These are CPU checks; physical acceptance requires a source-stable kernel,
checker/config manifest and the admitted finite recovery route.

`driver/qcom-audio/tools/capture-power-image.py` captures the actual kernel,
both compact checkers, explicit configurations and a linked-source receipt.
Supply a fresh task output directory, the qualified init/DTB, and the prior
native qualification Cargo targets through `--qualified-deps`. Those dep-info
paths seed registry source fingerprints before compilation; unknown or changed
inputs refuse. The tool checks the empty finite-watchdog chosen property,
embedded init and the official raw Image conversion. It never packs or boots
a phone image. The parent supplies fresh entropy when packing each boot.
