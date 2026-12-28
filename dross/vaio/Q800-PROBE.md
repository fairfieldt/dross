# VAIO q800 diagnostic probe (`vaio-q800-probe`)

`cargo xtask build|install|run|stop vaio-q800-probe` is a diagnostic S4 probe for booting the shared 68040 q800
Dross image through the pinned Crusoe TM5800 runtime on the Sony VAIO PCG-C1MSX. It is not the interactive
`vaio-q800` target and never claims a working desktop or automated return loop.

## Build, install, probe

- `build vaio-q800-probe` builds the ordinary shared q800 image (`m68k/build-shared.sh`) and wraps it with the pinned
  `crusoe-runtime` source archive. The runtime loader arms the ALi M7101 watchdog explicitly with `--wdt-sec` (the
  target currently uses 300 s, manifest regCC `0x85`); `--no-wdt` is not used. The exact built bound is recorded in
  `vaio-q800.json`; `run` refuses a `--seconds` value that differs from it.
- `install` fetches and verifies the manifest/ELF before touching the VAIO, then stages only `D:/dross/kit.kernel` and
  the existing `D:/dross/grubenv` through the netboot agent's ACPI S4 cold cycle (`once=0, next=netboot,
  args=mode=stage1-install, wake=8`). It does not write firmware/CMS, the i586 boot slots, or
  `D:/dross/quadra-dross.hda`; the build uses a sparse size-only fixture for that file's length.
- `run` requires an exact matching install and stages a bounded probe (`once=2`, `next=netboot`,
  `args=mode=stage1-install`, loader `wdt_sec` bound, full regCC `wdt=02000085` for the agent's GRUB env). It waits
  for the netboot agent to return, retains `result.json`/`evidence.json` and webcam frames, and fails closed. There
  is no verified host-visible guest serial/app transcript yet, so a webcam frame, netboot return or watchdog reset is
  never reported as app readiness.
- `stop` has no early runtime control. It waits for netboot reconciliation and records `clean_end: false` and
  `guest_fs_graceful: false`; it reports that the mounted guest filesystem was not gracefully shut down.

## Watchdog encoding

The netboot agent's `wdt` value is GRUB's `setpci cc.l=<value>:020000ff` value. Passing only `85` leaves
`WDT_RESET_EN` (bit 25) clear and does not arm the ALi M7101 watchdog. Use the full 32-bit value, e.g.
`02000085` for 300 s. The probe runtime additionally arms `RV32_WDT_REGCC` in its loader from `--wdt-sec`, so the
bound does not depend on GRUB.

## Diagnostic recovery requirement

The netboot agent's S4 entry is a correct cold cycle, but a loader watchdog expiry is a **warm reset**. A corrected
physical probe reset after the 5-minute guest bound, then stopped at BIOS `0211/F1`; the Pi UDC was not attached, so
an F1 press through the Pi failed. An on-site F1 press on the built-in keyboard may be required to return the
machine to Linux netboot. The pinned runtime now requests guest shutdown and implements a checked S4 path,
but its first physical qualification still ended at F1 after a successful guest storage drain. The cause is under
investigation (`results/q800-storage-audio-vaio-20261227/s4-hardware-failure/`). Do not claim an automated return
until this path passes hardware qualification. `run`/`stop` results retain this recovery warning.

## Tests

```sh
python3 vaio/test_q800_runtime.py
python3 vaio/test_q800_probe.py
python3 tools/test_platform.py
cargo check -p xtask --offline
```

The runtime source pin is declared in `platforms.toml` `[inputs.crusoe-runtime]`; when it is updated, keep the
`crusoe-runtime` archive name in `[targets.vaio-q800-probe].args` in sync.
