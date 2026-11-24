# SDM845 platform ownership

This package supplies pure command-DB, RPMh, boot-floor ledger, power-profile,
UFS handoff and lease-publication mechanisms for the native OnePlus6 port.
The kernel owns the shared coordinator and actual process/epoch-bound leases.
See [BROKER.md](BROKER.md) for its interface and custody rules and
[PROVENANCE.md](PROVENANCE.md) for pinned sources and physical observations.

`qcom-platform-check` maps only readonly GCC/RSC Memory grants, aligned SRAM
pointer words and the exact kernel-validated DB snapshot. Its optional inherited
UFS snapshot first qualifies actual GCC power/branch state and then derives a
READ-only controller mapping. It writes no MMIO and creates no DMA domain.
The DB parser distinguishes structural metadata from scalar versus explicit
mask BCM conversion; the observed ACV width0/VCD11 is supported without
relaxing scalar checks.

`qcom-ufs-lease-check` requests the fixed kernel UFS profile through syscall 151,
then verifies stopped empty transfer/task lists. It performs no DMA, descriptor
or storage I/O. A new hardware acquisition requires the kernel's physically
accepted finite operation-guard provider; absence of that provider refuses
before platform accesses. Root controls first hardware qualification.

A successful UFS lease requires actual acknowledged CX/MX/XO, source-qualified
VIN/LDO/interconnect votes, GCC/GDSC/root/branch holds, and the private bounded
list-stop receipt. Scalar BCM boot floors retain the maximum encoded X/Y;
ACV is X0/YBIT3. The source never lowers an unknown inherited boot floor.
Any uncertain power/stop/publication outcome retains custody for reset and
refuses retry; user handle close never sends an off-vote. Sleep/wake programming,
power-down, full cold PHY initialization, and WLAN/touch profile adapters remain
outside the currently implemented kernel profiles.

## Bootstrap mapping

| Name | Meaning |
| --- | --- |
| `hardware/qcom-gcc-52000`, `77000`, `82000`, `8c000` | Readonly GCC page Memory grants (each name includes full prefix) |
| `hardware/qcom-rsc` | Readonly APSS drv2 RSC0x179e0000+4000 |
| `hardware/qcom-gcc-44000`, `71000`, `hardware/qcom-gpucc` | Readonly admitted Adreno inventory |
| `qcom-cmd-db-pointer` | Readonly SRAM page0x0c3f0000; offset12/16 words |
| `hardware/qcom-cmd-db` and `qcom-cmd-db-bytes` | Exact validated snapshot bytes; exclude backing-page padding |
| `resource/qcom-ufs-power` | Exact kernel UFS profile authority |
| `resource/qcom-gpu-power` | Exact kernel Adreno profile authority |
| `resource/qcom-bt-power` | Exact kernel profile 8: Bluetooth UART (GENI engine 6) controller clock votes and the L7A/L17A/L25A words Wi-Fi votes (`src/bt.rs`). The lease authorizes `BT_UART_CONTROL` with the exact `resource/qcom-bt-uart` grant. Both require the stock UART and `bt_wcn3990` nodes in the handed tree. |
| `resource/qcom-ufs-regs` | Scoped standard controller range; driver acquires kernel lease first |
| `resource/qcom-ufs-dma` and group/granule values | Isolated apps-SMMU authority; kernel checks actual caller lease and fresh handoff state |
| `resource/qcom-usb-power` | Kernel USB device-mode profile 7 (`usb.rs`): rails, SN11, GDSC, resets, rates, branches |
| `resource/qcom-usb-core`, `-qscratch`, `-phy` | DWC3, wrapper and QUSB2 pages; the kernel maps them only for the USB lease holder |
| `resource/qcom-usb-dma` and group value | The DWC3's private Apps SMMU bank (stream 0x740); lease holder and a halted core only |
| `qcom-usb-phy-seq` | The handed tree's QUSB2 init sequence, one of the two stock ones |

Physical inventory established command DB0x85fe0000+3520, RSCv1.1/config80008104,
UFS CAP1587031f/VER210/HCE1/HCS10f, transferRUN1 with empty doorbells, and
ARC maximum corners MX4/CX7. Readonly observation alone does not authorize DMA
rebinding. Mutating power transitions, safe-stop and disk I/O still require
physical qualification; host/QEMU checks do not establish them.

## Validation

From `dross/`:

```sh
CARGO_TARGET_DIR=target/phone-storage cargo test -p qcom-platform --lib
CARGO_TARGET_DIR=target/phone-storage cargo build --release --target aarch64-unknown-none -p qcom-platform --features native --bins
```

Tests cover bounded DB parsing, actual ACV/CN0 metadata, ARC translation,
active-TCS isolation, canonical retained floors/VCD commits, every UFS power-write
failure, list-stop ACK/race/timeout custody, readonly refusal before UFS mapping,
private request parsing and concurrent lease-publication quarantine. Native
profiles keep shared writable controls in the kernel; inventory receives only
readonly Memory grants. Evidence belongs in the primary checkout's
`results/oneplus-6/port-20261111/storage/`.
