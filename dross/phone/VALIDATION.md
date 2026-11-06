# Phone tools validation

Tested source: branch `6t/tools` at `7319692`, based on `0e80311`. The commit after it adds only this record and the README.
Tools: QEMU 11.1.0 under HVF on an M3 Ultra running macOS, Python 3.14.7, Rust 1.99.1, dtc 1.8.1.

This is host tools and QEMU only. **No phone was involved.** ABL's rules are our reading of Qualcomm's reference source, not
OnePlus's binary. Logs and framebuffer captures are in `results/oneplus-6t/tools/`.

| Check | Command | Result |
| --- | --- | --- |
| Fixture | `phone/fixtures/build.sh ~/dev/linux` at `5619b098e2fb` | Same SHA-256 as the proposal's `fajita.dtb`, `dd0abaab...` |
| FDT reader | `phone/test_fdt.py` | 12 pass: NOP at every token boundary, nopped nodes and properties on fajita, `dtc` reads `pack()`'s output |
| Reserved regions | `phone/test_no_map.py` | 10 pass: 22 regions, 344,297,472 bytes (328.35 MiB), with `removed-region` and `rmtfs-region` |
| Boot image | `phone/test_boot.py` | 55 pass: same Image and DTB back through `mkboot.py` and `abl_sim.py`, each rejection, each limit |
| Stub | `phone/test_stub.py`, 4 runs | 9 pass each, details below |
| Packaging only | `aarch64/build.sh`, `rv64/pack.py`, `mkboot.py`, `abl_sim.py` | `dross-aarch64.Image` and its bundle come back identical. Not booted: at `d93394d` it can't run at `0x80080000` |

## Stub on QEMU `virt`, `-m 2G`, `-device loader`

The line was read back from the framebuffer with the monitor's `pmemsave`, and every pixel had to match a rendering of it.

| Case | Line | Result |
| --- | --- | --- |
| `hvc` copy at `0x80080000`, placed by `mkboot.py`, `abl_sim.py` and `load.json` | `04 610F0000 0080000000 9444C004` | QEMU exits 0 after 10.3 s |
| `hvc` copy at `0x40201000` and at `0x7fff3000` | The same | Exits 0 after the delay |
| Phone image, unchanged, `virtualization=on`, where virt answers on `smc` | `08 610F0000 0080000000 9444C004` | Exits 0 after 10.5 s |
| Phone image, unchanged, plain `virt`, where `smc` is undefined | Red: fault at the `smc` | Keeps running |
| `udf` in place of the call to `first_contact` | Red: `ESR` class 0, `ELR` at the `udf` | Resets after the delay |
| PSCI function changed to an unknown one | Magenta: `FFFFFFFFFFFFFFFF` | Holds |

A separate program's `mrs` and `stp` gave the same four registers. The 16 bytes after the frame stayed zero. The `virtualization=on`
case enters at EL2, so it exercises the instruction, not the phone's entry level.

## What this can't show

Whether writes reach the panel, what OnePlus's ABL does, QHEE's response to `smc`, cache behaviour (HVF hides missing
maintenance, and the M3 reports `IDC`), and timing on Kryo cores. `MIDR` here is what HVF shows, not a part number.
