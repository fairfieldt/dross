# Fixed ADSP metadata inventory

`phone-adspcheck` makes the fixed `ADSP_INVENTORY` (124) request using the
`resource/qcom-adsp-inventory` read authority. There are no caller-selected
addresses, hosts, items, firmware, power profiles or timeouts. The result is
one read-only 4096-byte copied page in the versioned `qcom_audio::inventory`
format; the checker also requires a writable mapping to be refused.

The kernel retains an actual finite watchdog ticket through the existing
shared SMEM lock3's release receipt and guarded handle publication. The exact
SMEM reservation is mapped through a separate kernel-only Normal-NC, read-only,
NX alias. Registration alone performs no SMEM mapping or reads. Admission
requires the current FDT reservation, allocator exclusion, no WB direct-map
alias and compatible existing NC aliases; Device/unknown aliases refuse.

The fixed capture reads the first 208 bytes, the final 4096-byte partition
table, and the host0/2 partition and allocator headers, with a second partition
header check before release. It follows at most 512 item headers and reads at
most 16 KiB total. Only descriptors for items429,443,478,479,480 are returned.
CMDDB data comes from the existing private copied snapshot, for the fixed
resources `cx.lvl`, `xo.lvl`, `CE0`, `SN11`, `SN0`, `SH0`, `MC0`, `ACV`.

There is no DSP power vote, AOP message, PAS operation, reset, ADSP register
access, SMEM allocation/publication, FIFO payload read or readiness inference.
The kernel report has no mutable user alias. Failure parks the checker until
the already qualified finite boot recovery; this is not a long-lived audio
service or a playback test.

From the task worktree:

```sh
python3 driver/qcom-audio/tools/check-inventory.py \
  --out dross/target/phone-graphics/audio/inventory-tests \
  --dtb dross/target/phone-bringup/dross-enchilada.dtb
cargo test --manifest-path driver/qcom-audio/Cargo.toml \
  --target-dir dross/target/phone-graphics/audio/power-host
cargo test --manifest-path driver/adreno630/Cargo.toml --test watchdog-runtime \
  --target-dir dross/target/phone-graphics/audio/watchdog-host
cargo build --release --manifest-path dross/phone/adspcheck/Cargo.toml \
  --target aarch64-unknown-none \
  --target-dir dross/target/phone-graphics/audio/checker
python3 dross/rv64/module.py \
  dross/target/phone-graphics/audio/checker/aarch64-unknown-none/release/phone-adspcheck \
  dross/target/phone-graphics/audio/phone-adspcheck-1.elf
```

The source-extracted host tests exercise the real capture, shared lock,
readonly adapter, syscall input checks, guarded publication and PTE policy
helpers with synthetic CPU memory/arbitration. The actual adapted FDT is a
test input. They do not execute physical page-table walks, lock3 or watchdog
hardware. QEMU verifies native checker entry and the missing-authority park
only. Primary source hashes and test receipts are in
`results/oneplus-6/port-20261111/audio/adsp-inventory-*`; no physical inventory
acceptance is claimed by these CPU tests.
