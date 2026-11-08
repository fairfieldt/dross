# Source and acceptance boundaries

This describes the pending release source at `80423aaf` on 2026-11-07. The last
reviewed remote `main` is `7d8a619d`; these additions have not yet been published
to main. A source feature, a successful build and a measured hardware run are
separate claims. Use each run's full source and artifact hashes when repeating it.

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
toolchain, ARM includes Git but not Cargo/rust-analyzer, and RV guest Rust tooling
is deferred. Tailscale binaries and persistent state paths do not establish
enrollment, real-server authentication or policy approval.

## Measured scope

| Profile | Retained evidence | Remaining release gates |
| --- | --- | --- |
| Mac Pro/D700 | Earlier Vulkan/native-window checks; current370 CPU full-app checks; isolated bus06 wgpu scene and checked GPU release | Matching release full desktop/apps on physical hardware; dual-D700 behavior is not established by a bus06 scene |
| LCD Deck | Earlier physical GPU/input/network checks and finite stock-return control; d99 CPU full-app cohort | Current370 emulated USB flush/file failure remains unresolved; matching release full-app, physical OSCR3 touch/keyboard and recovery acceptance |
| Five/Unmatched | Native boot, Cedar/GLES, USB/network and NVMe filesystem/root evidence in the RV guides | Matching release full-app/game/cleanup checks; native SD integration is not complete |
| AArch64 QEMU | Software desktop, files, Git, Doom and classic Quake CPU evidence | Matching release and full persistent 6T profile acceptance; QEMU is not Snapdragon hardware |

The 6T layout runner checks real widgets/system keyboard under emulated virtio
multitouch at native framebuffer sizes. It does not measure physical reach,
latency, phone firmware or Deck touch after suspend. Hardware cursor candidates
are excluded from this release source; the required human visual approval has
not occurred. Software pointer and touch APIs remain present.

Evidence is retained outside the branch under `results/continuing-work-20261107/`
(including `GRAPHICS-PROGRESS.md`, `RELEASE-DECK-AUDIT.md`, game handoff and platform
reports), `results/full-platform-370-20261107/` and the older paths cited by each
guide. Dated validation documents describe their exact cohorts, not all later
source. The RV idle tick is a workaround; neither it nor a non-reproducing USB
diagnostic establishes an original cause or a performance fix.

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
