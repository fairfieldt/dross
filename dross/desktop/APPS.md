# Applications

Dross has one set of applications for every platform. They are listed in [oscar/catalog.toml](oscar/catalog.toml), and every
platform's image takes its apps from there:

- `cargo xtask image PLATFORM` builds each program from the same source and features on every architecture
  (`tools/app_catalog.py`, `recipe`). It writes the launcher's list (`apps.conf`) from the catalog and gives it to
  the launcher as `apps`, so the launcher lists exactly the catalog's apps.
- Each image's build runs `tools/app_catalog.py check PLATFORM DIR`, which fails if the image lacks a catalog app or
  carries one the catalog doesn't ship there.
- `tools/ship.py` sends the same programs and list to a running machine: its program table for the machine's
  architecture (`uname -m`) comes from the catalog's recipes, and `--apps` sends the catalog's list for that machine
  (hallow for AArch64, indite for x86_64, or `--platform NAME`). A shipped list comes before the image's own in the
  launcher, so a newly shipped app shows without a new image.
- `tools/test_app_catalog.py` checks the catalog, that no builder keeps its own list, and the image check itself. It is a
  step of the stability suite (`stability/run.py`, `host-app-catalog`).

A platform declares the capabilities it gives programs (`provides`): `gpu`, `vulkan`, `gl`, `network`, `audio`,
`files`, `camera`, `microphone`, `location`, `bluetooth` and `linux` (the Linux compatibility layer with a root). An app lists what it can't run without (`needs`), and what it uses when it's there and
does without otherwise (`uses`): Quake plays silent without audio, Notepad edits without saving without files. An app
whose needs a platform lacks, or that a platform doesn't ship for any other reason, has an exception under that platform
with the reason. Without one, the catalog doesn't load. Nothing ships in the app's place. Remove the exception when the
reason is gone.

## Checking a booted image

The launcher logs the list it loads (`launcher: lists ...`). `tools/app_catalog.py check-log PLATFORM LOG` compares that
with the catalog.

- AArch64, under HVF on an ARM Mac: `aarch64/run-desktop.py --headless DIR/image`, then `check-log aarch64` on its
  `serial.log`.
- x86, under KVM: `desktop/ui-native/test-qemu.py --catalog DIR deck` (or `indite`) boots a `cargo xtask image` output's
  own launcher, list and programs on the CPU window server and runs the check.
- RISC-V, under QEMU on voyage (never TCG on a Mac): `rv64/build-graph.py --platform five-vm` and `rv64/run-graph.py`
  boot the same graph as the board, then `check-log five` on its log.

## App data

Apps get their data only through Dross's file service, as the launcher grants it. Each app's data is a folder of its own
at the root of the user's files, named in its catalog entry (`data`): Quake's is `Quake`, with the player's paks in
`Quake/id1`, and its saves and settings land there too. Doom's is `Doom`. No app reads data from boot-image Memory or
from a platform's own mounts.

The data goes in the same way everywhere:

- Where a builder makes the user's files, it installs every app's folder (`app_catalog.install_data`): the x86 data
  volume's `home/` (`deck`, `indite` with `--data`), and the AArch64 QEMU disk's `home/` (`aarch64`, made once per
  output directory).
- Where the user's files live outside any image (hallow's USB disk, the Unmatched's NVMe home), copy the folder there
  once. Over SSH it is `/disk/home/Quake/id1/`. An app whose folder is empty says what to put there.

A launcher entry reaches its folder as `folder:NAME` (task #2056's launcher): that folder alone, created if missing.

An app that needs one file the user chooses, and nothing else of theirs, reaches `picker` (the browser does). It asks the
launcher, which shows the file chooser (`desktop/file-chooser`) over the user's files in a window over the app's, and
gives the app that one file, open for reading, or for writing when saving. The app sees no folder and no path.

Files every app shares read-only come from the resource service, `oscar-resourced`, which init runs on every platform:
the fonts, the one bundle of CA roots (`resources/ca/roots.pem`, Mozilla's, refreshed with `resources/ca/update.py`) and
Scrawl's word list, and Ladybird's bundled resources. An app reaches it as `resources`; each file is one read-only memory, so every app maps the same
pages. A restarted service is found again through the app's view of it.

Nothing reads data another way now: `[transitional]` in the catalog is empty, and may only stay so.

## The data disk

Every data disk has the same folders at its root, which the Linux side sees at `/disk` (`desktop/tools/desktop_graph.py`):

| Folder | What |
| --- | --- |
| `home/` | The user's files, apps' folders among them |
| `oscar/` | Programs and the app list shipped with `tools/ship.py`; `/oscar` links to it |
| `log/` | The kernel log of this boot and the three before it (`unix/probe/logd.c`) |
| `.tailscale/` | tailscaled's state |
| `wifi/` | The saved Wi-Fi network, hidden from Linux programs (fsd's `%wifi-root`) |
| `settings/` | The desktop's settings, settingsd's private store, hidden from Linux programs (fsd's `%settings-root`); hallow keeps it on its system disk instead |

A disk laid out before this keeps its folders where they are, because older images it can still boot (an installed
system, a rollback slot) read them there. fsd's `%link=NEW:OLD,...` makes each shared name a link to the old folder,
and fsd serves a root given by such a link from the folder it leads to (the Deck's and indite's `/.tailscale`). Every
link is checked first; if anything is unexpected nothing changes. `aarch64/test-virtio.py layout` runs it on a copy of
an old layout, then boots an older fsd on the result.

## Shipped programs and newer images

`tools/ship.py` writes beside each shipped program and app list, as `NAME.source`, the commit it was built from and
when it was shipped. The image gives the launcher and tray lines `%image-time`, when it was built. A file shipped
before the image was built, or with no record, is retired: init runs the image's launcher or tray, the launcher starts
the image's program and lists the image's apps, and the log says so once (`... is retired; ...`). A build shipped
after the image was built runs, whatever commit it came from. Nothing is deleted, and shipping again brings it back.
`aarch64/test-virtio.py shipped-age` checks init's side.

### Live updates on i586

On a running VAIO with a Dross SSH host alias, `desktop/tools/ship.py --host HOST oscar-camera-view` builds
a self-contained Pentium app and writes its override to `bin/VERSION`; reopen Camera to use it. To ship the
split version instead, add `--file BUILD/toolkit/oscar-camera-view` from the normal build output.
The tool checks the app and sibling `oscar-toolkit`, verifies the runtime identity and installs the provider
as `oscar-toolkit.ID` **before** making the override visible. `--rollback` restores the previous program and
source record; it never removes a toolkit that the restored app might need. `--remove` reveals the image's
program. None of these edits the A/B slots, their content store or the app list.

`desktop/tools/ship.py --host HOST --restart mb86393d` builds that driver's self-contained i586 ELF and
stages it in `/tmp/services`. Init must report a new start **and** `(shipped)` for success; an image which
only starts the built-in is not a successful live update. As on the other machines, a driver override in
`/tmp` is for the running session, not the next boot.

### Resource Monitor

Resource Monitor shows scheduler CPU time as a share of all online CPUs and uses free physical RAM for the
system memory gauge. Each process row shows its RAM-backed mapped ranges. Shared ranges count in each process,
and pageable ranges include pages that can be faulted in.

The desktop graph starts `oscar-telemetryd` with a read-only telemetry resource and permission to register
`desktop/telemetry`. The monitor gets a view of that service and the shared font service. The broker collects up to
128 live processes on request, shares samples across clients for 900 ms, and sits idle between requests.
The monitor polls once per second while focused and every three seconds in the background.

On an image with telemetry, ship `oscar-resource-monitor` and `oscar-telemetryd` by program name using `tools/ship.py`.
Init restarts the broker with its original grants, and open monitor windows reconnect. An older image needs the new
kernel and desktop graph before the app can read telemetry.

## What each platform ships

From `tools/app_catalog.py table`. The platforms are `cargo xtask image`'s: `deck` (Steam Deck), `indite` (Mac Pro
6,1), `five` (HiFive Unmatched), `aarch64` (QEMU virt and the OnePlus 6T), `x86-vm`
(x86 QEMU, with no GPU for programs), `hallow` (M2 MacBook Air); and `phone`, the
OnePlus touch shell (`phone/shell_image.py`, `aarch64/phone.py`), whose image carries native programs only: its Linux
root and Linux programs, the browser and Python are on its disk (the catalog's `disk`, put there by `tools/ship.py
--missing`); and `vaio` (Sony VAIO PCG-C1MSX, 32-bit x86 with a Pentium's instructions and 112 MB, and its QEMU twin
`vaio-vm`, `i586/build-graph.py`), whose image carries the desktop's own parts and Terminal: its other apps come with the resident install in the image's content-addressed store, and what it can't run yet says why in the catalog. and `q800` (QEMU Quadra 800, Motorola 68040 with a native, diskless image: `m68k/build-shared.sh` and `m68k/desktop.py`), which carries only the native apps that build and run without Linux, files, network or a GPU yet. A cell says how the app runs there: as a Dross program
(`native`) or a Linux program (`linux`).

| App | deck | indite | five | aarch64 | x86-vm | hallow | phone | vaio | q800 |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| Terminal (`oscar-term`) | linux | linux | linux | linux | linux | linux | linux | linux | no |
| Notepad (`oscar-notepad`) | native | native | native | native | native | native | native | native | native |
| Scrawl (`oscar-scrawl`) | native | native | native | native | native | native | native | native | native |
| Recorder (`oscar-recorder`) | native | native | native | native | native | native | native | native | no |
| Six (`oscar-six`) | native | native | native | native | native | native | native | native | no |
| Oscar (`oscar-chat-gui`) | native | native | native | native | native | native | native | native | no |
| Lichess (`oscar-lichess`) | native | native | native | native | native | native | native | native | no |
| webb3 (`oscar-webb3`) | native | native | native | native | native | native | native | native | no |
| Rag (`oscar-rag`) | native | native | native | native | native | native | native | native | no |
| Python (`oscar-python`) | native | native | native | native | native | native | native | native | no |
| Every Control (`oscar-controls`) | native | native | native | native | native | native | native | native | native |
| GPS (`oscar-gps`) | native | native | native | native | native | native | native | native | no |
| Settings (`oscar-settings`) | native | native | native | native | native | native | native | native | native |
| Resource Monitor (`oscar-resource-monitor`) | native | native | native | native | native | native | native | native | native |
| Camera (`oscar-camera-view`) | native | native | native | native | native | native | native | native | no |
| Photobooth (`oscar-photobooth`) | native | native | native | native | native | native | native | native | no |
| Doom (`oscar-doom`) | linux | linux | linux | linux | linux | linux | linux | linux | no |
| Quake (`oscar-quake`) | native | native | no | no | no | native | no | no | no |
| Diablo II (`oscar-diablo2`) | native | native | no | native | native | native | no | no | no |
| Browser (`oscar-browser-window`) | native | native | native | native | native | native | native | no | no |
| Ladybird (`oscar-ladybird`) | native | native | native | native | native | native | native | no | no |
| Tray (`oscar-tray`) | native | native | no | native | native | native | native | native | no |
| Resource service (`oscar-resourced`) | native | native | native | native | native | native | native | native | native |
| Telemetry service (`oscar-telemetryd`) | native | native | native | native | native | native | native | native | native |
| File chooser (`oscar-file-chooser`) | native | native | native | native | native | native | native | native | no |
| Settings service (`oscar-settingsd`) | native | native | native | native | native | native | native | native | native |

## Before the catalog

What each image shipped at da36fa3e, the integration head this replaced. Each builder kept its own list:

| | x86: Deck, Mac Pro | RISC-V: Unmatched | AArch64: virt, 6T | AArch64: M2 hallow |
| --- | --- | --- | --- | --- |
| Builder | `deck/build-desktop.py` | `rv64/build-desktop.py` | `aarch64/build-desktop.py` | `aarch64/apple/desktop.py` on the AArch64 build |
| Launcher's list | `desktop/oscar/apps.conf`, bundled | `apps.conf` rewritten for RISC-V, bundled | the launcher's built-in list, filtered by the modules present | as AArch64 |
| Programs built by | `tools/ship.py` table | its own `NATIVE` table and steps | its own cargo loops | as AArch64 |
| Terminal, Doom | Linux | Linux | Linux | Linux |
| Notepad, Scrawl, Six, Oscar, Lichess, webb3, Python, Every Control | native | native | native | native |
| Quake | vkQuake (`oscar-quake`), Linux, RADV through gpud, no audio | QuakeSpasm (`oscar-quakegl`), Linux, r600 OpenGL | QuakeSpasm, softpipe | QuakeSpasm, softpipe, audio with `--audio` |
| Browser | absent | absent | with `--browser`, on the CPU | with `--browser`, on the AGX with `--agx` |
| Rag | absent | absent | absent | absent |
| Tray | yes | absent | yes | yes |

The catalog keeps what each platform could run and records why for everything else. Two things changed for the user:
the M2 and AArch64 launchers now list from the catalog rather than the launcher's built-in list (the same apps; webb3's
window is 960x680 as elsewhere, and Oscar's command is `oscar-chat` as elsewhere), and Quake is named "Quake" everywhere,
with an audio stream where the platform has audio. QuakeSpasm and a second, wgpu Quake have since been retired: vkQuake is
the one Quake.
