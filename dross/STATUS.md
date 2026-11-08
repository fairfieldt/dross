# Source and acceptance boundaries

This guide separates implemented source capabilities from measured acceptance.
Use each run's full source and artifact hashes when repeating it. The evidence
and remaining checks below are dated 2026-11-07; later builds need their own
matching-cohort validation.

## Desktop source

OSCR version 3 connects the server, clients, Linux adapters and trusted system
keyboard. Rebuild them together. The shared catalog has eleven entries on
supported hardware profiles: Scrawl, Notepad, Six, Terminal, Oscar, webb3,
Python, Every Control, Doom, Quake (classic) and Quake wgpu. Software/ARM
profiles expose ten, retaining classic Quake and omitting hardware-only wgpu.
Session helpers and the terminal stream client are not additional catalog apps.

Quake wgpu has local original-engine simulation, New game, Resume, Console and
Quit. It has no save/load menu or audio. Classic Quake retains its existing
engine/UI; packaged game paths run silently. Vulkan/native Memory import and
GLES/readback have different runtime requirements. See the
[game guide](desktop/quake-wgpu/README.md).

File and network broker grants create fresh connections for repeated launches.
Full images carry editable source and writable file roots; persistent data is
installed separately. Six's tools depend on the profile: x86 `--six` adds its
toolchain; the AArch64 `--profile 6t` includes Git, but the regular ARM desktop
does not. The 6T builder prepares pinned on-disk Rust/Cargo/analyzer tools;
the `b5ad7b59` HVF cohort passed a small crate build/run and Six diagnostics. See
[6T tools](aarch64/TOOLS.md). RV guest Rust tooling is not integrated; availability
experiments do not establish support. Tailscale binaries and persistent state paths do not establish
enrollment, real-server authentication or policy approval.

## Measured scope as of 2026-11-07

| Profile | Retained evidence | Remaining checks |
| --- | --- | --- |
| Mac Pro/D700 | `788748ec` physical app frames, Notepad/Six file checks and hardware compositor; earlier isolated bus06 wgpu scene/release | Complete game/tool acceptance; Webb3's 1024-pixel window correction; dual-D700 behavior is not established by a bus06 scene |
| LCD Deck | Earlier physical GPU/input/network checks; new finite `788748ec` attempts return to SteamOS | Current full desktop does not reach authenticated native SSH; startup diagnosis, physical OSCR3 touch/keyboard and app acceptance remain required |
| Five/Unmatched | `788748ec` native app/file persistence, Python close/reopen, Doom/classic Quake input and clean teardown; earlier NVMe root and FU740 SPI SD write/readback | New wgpu game initialization/close fails while building world resources; default desktop SD wiring and cold-power/failure coverage |
| AArch64 QEMU | `b5ad7b59` ten app draws, Cargo build/run, Six build and real analyzer diagnostics/clear; earlier file/game controls | Final merged-source full-profile acceptance; guest-clean shutdown and power-loss recovery; QEMU is not Snapdragon hardware |

The 6T layout runner checks real widgets/system keyboard under emulated virtio
multitouch at native framebuffer sizes. It does not measure physical reach,
latency, phone firmware or Deck touch after suspend. The optional D700/Deck
hardware-cursor candidate is not included in the documented profiles; its human
visual approval gate is separate from automated graphics checks. Software
pointer and touch APIs remain present.

Evidence is retained outside the branch under `results/continuing-work-20261107/`
(including `GRAPHICS-PROGRESS.md`, `RELEASE-DECK-AUDIT.md`, game handoff and platform
reports), `results/full-platform-370-20261107/` and the older paths cited by each
guide. Dated validation documents describe their exact cohorts, not all later
source. The RV idle tick is a workaround; neither it nor a non-reproducing USB
diagnostic establishes an original cause or a performance fix.

Five already has a native FU740 SPI SD block driver and a separate fsd/ext4
acceptance payload. Its 2026-11-06 writes, sync, independent warm-reset readback
and firmware-range refusal checks are recorded in
[RV validation](rv64/VALIDATION.md#microsd-read-and-write-2026-11-06). Reuse that
implementation for desktop wiring.
The Deck uses a different SDHCI controller, requiring its own implementation
and acceptance; Five's SPI proof does not cover it.

## Build and recovery

Use a clean checkout and its own targets. Retain manifests, private inputs and
proof outside `target/`; never consume another checkout's target. Current full
images require a matching kernel/services/gpud/shim/windowd/apps/OSCR cohort.
See [full x86 images](desktop/tools/FULL-IMAGES.md),
[RV desktop](rv64/DESKTOP.md), [ARM desktop](aarch64/README.md) and
[6T profiles](aarch64/PHONE.md).

Physical staging requires a current controller reservation and exact device,
EFI and restoration checks in [HARDWARE.md](stability/HARDWARE.md). Keep a
reservation on uncertain restoration. A finite init reboot/watchdog is a bound
to test, not proof of recovery from every hardware hang. Do not install a full
data tree for a RAM-only diagnostic or reuse a filesystem without authorization.
