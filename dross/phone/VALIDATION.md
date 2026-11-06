# Phone tools validation

Tested source: branch `6t/tools` at `ae39161`, based on `0e80311`. The commit after it adds only this record and the README.
Tools: QEMU 11.1.0 under HVF on an M3 Ultra running macOS, Python 3.14.7, Rust 1.99.1, dtc 1.8.1.

This is host tools and QEMU only. **No phone was involved.** ABL's rules are our offline reading of OnePlus's 11.1.2.2 binary
and Qualcomm's reference source. `run.py` has only met a fake of fastboot. Logs and framebuffer captures are in
`results/oneplus-6t/tools/`.

| Check | Command | Result |
| --- | --- | --- |
| Fixtures | `phone/fixtures/build.sh ~/dev/linux` at `5619b098e2fb` | Mainline's tree has the same SHA-256 as the proposal's `fajita.dtb`, `dd0abaab...`. Dross's tree rebuilds to `e85a8371...` |
| FDT reader | `phone/test_fdt.py` | 12 pass: NOP at every token boundary, nopped nodes and properties on fajita, `dtc` reads `pack()`'s output |
| Reserved regions | `phone/test_no_map.py` | 19 pass: mainline's 22 at 328.35 MiB, with `removed-region` and `rmtfs-region`; union 23 at 329.35 MiB, plus 4 mappable |
| Boot image | `phone/test_boot.py` | 65 pass: same Image and DTB back, computed addresses with no ramdisk and a large one, each rejection, each limit |
| Fastboot wrapper | `phone/test_run.py` | 14 pass against a fake: session ends after any failure, denied commands never reach fastboot |
| Stub | `phone/test_stub.py`, 4 runs | 9 pass each, details below |
| Packaging only | `aarch64/build.sh`, `rv64/pack.py`, `mkboot.py`, `abl_sim.py` | `dross-aarch64.Image` and its bundle come back identical, `x0` `0x853f1000`. Not booted: at `d93394d` it can't run at `0x80080000` |

## Stub on QEMU `virt`, `-m 2G`, `-device loader`

The line was read back from the framebuffer with the monitor's `pmemsave`, and every pixel had to match a rendering of it.

| Case | Line | Result |
| --- | --- | --- |
| `hvc` copy at `0x80080000`, `x0` `0x853FE000`, placed by `mkboot.py`, `abl_sim.py` and `load.json` | `04 610F0000 0080000000 9444C004` | QEMU exits 0 after 10.5 s |
| `hvc` copy at `0x40201000` and at `0x7fff3000` | The same | Exits 0 after the delay |
| Phone image, unchanged, `virtualization=on`, where virt answers on `smc` | `08 610F0000 0080000000 9444C004` | Exits 0 after 10.4 s |
| Phone image, unchanged, plain `virt`, where `smc` is undefined | Red: fault at the `smc` | Keeps running |
| `udf` in place of the call to `first_contact` | Red: `ESR` class 0, `ELR` at the `udf` | Resets after the delay |
| PSCI function changed to an unknown one | Magenta: `FFFFFFFFFFFFFFFF` | Holds |

A separate program's `mrs` and `stp` gave the same four registers. The 16 bytes after the frame stayed zero. The
`virtualization=on` case enters at EL2, so it exercises the instruction, not the phone's entry level.

## Stub on `sdm845-lite`

One run on the QEMU stream's board, using the binary built in its worktree at 10:31 (head `4dec88b` when run, with other changes
in progress), so not a pinned version. No change to the image or `load.json`: `-M sdm845-lite,load=...` under HVF. The line was
`04 517F803C 0080000000 9444C004`, `smc` was answered, and QEMU exited 0 after 10.5 s. The `MIDR` is the value that board models,
not a hardware read. It's a manual check, not one of the tests above.

## What this can't show

Whether writes reach the panel, what the ABL binary does when it runs, QHEE's response to `smc`, cache behaviour (HVF hides
missing maintenance, and the M3 reports `IDC`), and timing on Kryo cores. On `virt`, `MIDR` is what HVF shows, not a part number.
