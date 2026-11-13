# Finite ADSP cold initialization check

`phone-adsp-initcheck` acquires the actual profile6 power lease with120, then
calls fixed128 with its authority, lease and immutable OEM `adsp.mdt` handle.
The kernel verifies the exact7452-byte SHA256/ELF layout and zero page padding,
copies it into private8192-byte NC memory, and performs fixed Probe64,
PAS1 InitImage and MemSetup. Both PAS calls must actually return raw transport0
and secure result0 before guarded initialized-handle publication.

Initialized state is not DSP quiescence, LOAD, authentication/reset, ready or
audio playback. No DSP/SMEM mapping, IRQ, caller address/PAS/size/timer returns.
The same nonrenewable12s lifecycle, process, real power, immutable MDT and
private metadata stay pinned until reset. Refusal parks for finite recovery.

```text
check-timeout 25000
native-check phone-adsp-initcheck 0 @resource/qcom-adsp-power=resource/qcom-adsp-power @resource/qcom-adsp-prepare=resource/qcom-adsp-prepare @module/adsp-mdt=mdt
sleep 5000
reboot
```

The `adsp-mdt` boot module is the exact public OEM metadata pinned by
`driver/qcom-audio/ADSP-FIRMWARE.json`. Never include LOAD blobs in this cohort.

```sh
python3 driver/qcom-audio/tools/check-adsp-prepare.py \
  --out dross/target/phone-graphics/audio/cold-models \
  --dtb dross/target/phone-bringup/dross-enchilada.dtb \
  --reference dross/target/phone-graphics/audio/reference \
  --metadata target/phone-wifi/firmware/modem-fat/image/adsp.mdt
cargo build --locked --release \
  --manifest-path dross/phone/adspinitcheck/Cargo.toml \
  --target aarch64-unknown-none \
  --target-dir dross/target/phone-graphics/audio/cold-checker
```

Actual-source CPU tests use explicit input/NC allocation, power, guard and SMC
fixtures; they prove no native ownership or firmware execution. Physical use
requires root review of the immutable native manifest and fresh boot entropy.
