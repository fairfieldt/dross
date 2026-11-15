# Adreno 630

Source-side bringup for the OnePlus 6 A6003 (`enchilada`, Adreno630v2).
The native firmware validator passed under Dross on QEMU. GPU/GMU execution,
accelerated rendering, and native display ownership have not yet been accepted
on the handset. Firmware scanout output from the kernel console is independent
of this driver.

Implemented:

- Legacy A630 flat GMU firmware validation (up to 32KiB) and SQE container
  extraction/security-version gate.
- HFIv1 queue layout, bounded command/ACK transport, corrupt producer/index
  refusal, explicit publication/invalidation and message sequence matching.
- GMU owner with GPU-local RSC/PDC sequencer/TCS setup, firmware/CM3 boot,
  bounded GX/SPTPRAC/OOB transitions, full legacy HFI boot handshake and DCVS,
  slumber and power-off. The platform backend must supply actual power leases,
  scoped SMMU mappings, device-visible cache operations, and cmd-db ARC votes.
- Common GPU power plan used by the actual kernel-owned APSS RSC singleton,
  with exact cmd-db ARC votes and
  source-qualified SDM845 GCC/GPUCC clocks. Shared PLL0 is read-only; unknown
  parent rates and inherited live GMU actors are refused. Unknown inherited scalar BCM boot floors use saturated14-bit X/Y holds;
  ACV keeps its separate enable mask. Actual firmware auxiliary data and
  physical power handoff remain gates before mutating power tests.
- Native GMU adapter using a process/epoch-bound kernel power lease and a
  separate scoped stream5 domain and kernel-owned
  no-WB-alias Normal-NC HFI/debug/log/dummy backing. `adreno-powercheck` only
  inventories qualified always-on power/clock registers. `adreno-leasecheck`
  acquires the real kernel power lease then inventories the post-clock state,
  without DMA or firmware. `adreno-gmucheck`
  runs real firmware/HFI boot only after the physical power gate is accepted.
- Full A630 GPU register/HWCG/protection catalog, SQE upload/ring setup,
  CP_ME_INIT, mandatory fixed PAS13 authentication callback, and
  CP_SET_SECURE_MODE. The separate GPU stream0 domain is established before
  GMU firmware raises GX. `adreno-cpcheck` requires a fresh cache-flush fence
  and matching owned NC CPU readback, then halts SQE and requests GMU slumber.
  Kernel watchdog qualification gates all physical PAS calls.
- Owned-buffer CP memory-write packets, cache-flush timestamp fence, required
  WHERE_AM_I read-pointer shadow update, bounded completion and quarantine of
  uncertain DMA state. The ring requires a fully initialized GPU; its unsafe
  constructor documents every prerequisite. It cannot accept arbitrary PM4.

`adreno-fwcheck` maps only read-only firmware Memory objects. It does not map
registers, load firmware into hardware, or claim acceleration. Bundle it as:

```text
native-check adreno-fwcheck 0 @module/a630-gmu=gmu @module/a630-sqe=sqe %gmu-bytes=32768 %sqe-bytes=34188
```

Firmware from official linux-firmware tag `20250211`:

| Input | Bytes | SHA256 |
| --- | ---: | --- |
| qcom/a630_gmu.bin | 32768 | da8d9b1b1f5c1a0b311f32567093b4828f3c80031dd8435f91ac13c664e173a6 |
| qcom/a630_sqe.fw | 34188 | 1c21b527d9183487cc550dabbb3f43e555df5a977a461934fc61f0635a9aa90c |

Keep binaries under the active task's `target/`, with their LICENSE.qcom.
They are rebuildable inputs, not evidence artifacts or committed fixtures.
The mainline OnePlus DTS requires **phone-signed**
`qcom/sdm845/oneplus6/a630_zap.mbn`; the generic SDM845 blob is not an
interchangeable signing identity. Secure GPU mode must be left through the
validated PAS13/ZAP path; do not guess a SECVID_TRUST_CNTL fallback.

## Hardware gates

The source/backend tests are CPU checks. No GMU firmware, CP execution, shader
or raster result is accepted on the physical handset yet. Next gates are:

1. Read-only GCC/GPUCC inventory and matching firmware command DB; preserve
   inherited platform bandwidth floors before mutating power votes.
2. Actual private NC DMA allocation/SMMU mapping, then GMU firmware/HFI boot
   and slumber with independently qualified recovery.
3. Phone-signed OEM ELF through fixed `authenticate_zap` authority, SQE/CP
   bootstrap and owned memory-write/fence/readback proof.
4. Shader/raster execution through a native Freedreno/Turnip adapter and the
   compositor. CP_MEM_WRITE alone does not establish accelerated drawing.

`adreno-gmucheck` consumes `gmu` + exact `gmu-bytes`, kernel chip-id, cmd-db,
qualified power/MMIO grants and stream5 DMA grant. `adreno-cpcheck` additionally
consumes `sqe` + `sqe-bytes`, immutable OEM full ELF `zap`, fixed
`resource/qcom-adreno-zap-auth`, and stream0 DMA grant. Both retain uncertain
hardware/DMA ownership until reset. Only one finite APSS RSC owner may run at
once; the kernel singleton serializes both profiles and enforces the shared
boot-floor ledger. Userspace has no writable shared GCC/RSC/GPUCC mappings.
The GMU mapping ends before GPUCC; the sole GX retention operation uses the
actual lease through fixed syscall 152 (`GPU_GX_CONTROL`). This operation does not switch GX off/on.

Use `cargo test --manifest-path driver/adreno630/Cargo.toml --target-dir
TASK_TARGET` from the repository root. Build `adreno-fwcheck` with feature
`native` and target `aarch64-unknown-none`; compact the ELF with
`dross/rv64/module.py`. This package is a separate workspace and does not
modify the AMD gpud or M2 AGX backend.

Source and validation evidence: `results/oneplus-6/port-20261111/graphics/` in
the primary checkout. The failed check against the earlier stale kernel image
is retained separately; `native-qemu-fresh.log` requires actual child output
and exit0 from the matching source cohort.

The SMMU backend admits device `EXECUTE`/`PRIVILEGED` attributes only for
Adreno GPU stream0. Other masters and DART refuse them; CPU NC mappings remain
NX. A630 ring and SQE are device-read/execute, the patched WHERE_AM_I shadow
is device-read/write/privileged, and fence/destination are read/write/NX.
The GPU context preserves incoming transaction privilege; UFS and GMU remain
forced-unprivileged. All leaves retain Normal-NC MAIR0 (`0x44`).

No existing firmware translation is forcibly adopted. Unknown SMR contexts
are refused before reading their TTBR/secure bank state because context-bank
number need not form part of the ASID/VMID TLB tag. A retired domain keeps an
enabled empty translation and pinned tables rather than falling through to an
unmatched firmware bypass stream. Fault/timeout retains custody until reset.

Kernel PAS13 uses only the immutable full OEM ELF, its exact signed metadata
and parsed code footprint. It retains image/metadata and the actual GPU lease
across the full secure lifecycle. Missing accepted recovery qualification
returns NotSupported before reads, NC allocations or hardware access. After a
definitive authentication, the operation returns custody to the still-armed
whole-boot guard; uncertainty never uses Drop cleanup or a retry. The fixed
15/18 second guard admits only the exact empty trusted-image chosen property
`dross,native-probe-watchdog` plus validated board/reset descriptors, actual
reset preparation, exclusive watchdog ownership and fresh counter progress.
Absent this admission the power/PAS providers remain unavailable. This finite
bring-up mode has no pet/disarm controls and is not a long-lived runtime mode;
normal-use images ask for `dross,deadline-guard` instead, which keeps the
deadlines on a kernel-renewed counter and leaves the watchdog off
(dross/phone/WATCHDOG.md, "Normal use"). The PAS slot is one-shot in both.

`tools/check-addresses.py --out TASK_TARGET --dtb STOCK_DTB` compiles the
pinned Linux and matching OnePlus R11 register accessors with address recorders.
It compares all used GMU/RSCC/PDC registers and expanded firmware/sequence
accesses to the shared checked Rust translator and actual stock resources.
CM3 SYSRESET is physical `0x507e000`; RSCC starts at `0x508d000`. The
userspace GMU grant ends at `0x5090000`, excluding GPUCC; fixed GX retention
uses the acknowledged lease in the kernel. This is a CPU/source comparison,
not hardware GMU or GPU execution evidence.
