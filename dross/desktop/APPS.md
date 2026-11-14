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
with the reason. Without one, the catalog doesn't load. An exception may name a `substitute` that ships in the app's place
until the reason is gone. Remove the exception when the reason is gone.

## Checking a booted image

The launcher logs the list it loads (`launcher: lists ...`), and what it leaves out for want of a GPU (`launcher: hides
quake-wgpu (no GPU)`). `tools/app_catalog.py check-log PLATFORM LOG` compares that with the catalog; it accepts a hidden
app only if the app needs a GPU.

- AArch64, under HVF on an ARM Mac: `aarch64/run-desktop.py --headless DIR/image`, then `check-log aarch64` on its
  `serial.log`.
- x86, under KVM: `desktop/ui-native/test-qemu.py --catalog DIR deck` (or `indite`) boots a `cargo xtask image` output's
  own launcher, list and programs on the CPU window server and runs the check.
- RISC-V, under QEMU on voyage (never TCG on a Mac): build with `cargo xtask image five --test`, boot
  `target/rv64-gl/desktop-test-bundle` with the image's `kernel.Image`, then `check-log five`.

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

These still read data another way, under `[transitional]` in the catalog. The list may only shrink:

| What | How it reads data now |
| --- | --- |
| Quake wgpu | The `assets` service, from a separate root (x86 `/quake`, the Unmatched's quake-assets disk) |
| Doom | The IWAD at `/freedoom1.wad` in the Linux root |
| Scrawl | Its word list as boot-image Memory |
| webb3, Lichess, Rag | Their CA roots as boot-image Memory |
| Browser | Its CA roots and fonts as checked boot-image Memory |
| Every app | The system fonts, from the launcher as boot-image Memory |

## The data disk

Every data disk has the same folders at its root, which the Linux side sees at `/disk` (`desktop/tools/desktop_graph.py`):

| Folder | What |
| --- | --- |
| `home/` | The user's files, apps' folders among them |
| `oscar/` | Programs and the app list shipped with `tools/ship.py`; `/oscar` links to it |
| `log/` | The kernel log of this boot and the three before it (`unix/probe/logd.c`) |
| `.tailscale/` | tailscaled's state |
| `wifi/` | The saved Wi-Fi network, hidden from Linux programs (fsd's `%wifi-root`) |

A disk laid out before this keeps its folders where they are, because older images it can still boot (an installed
system, a rollback slot) read them there. fsd's `%link=NEW:OLD,...` makes each shared name a link to the old folder,
and fsd serves a root given by such a link from the folder it leads to. Hallow's USB disk is one: `/home` leads to
`dross-m2/home`, and likewise `oscar` and `wifi`. Every link is checked first; if anything is unexpected nothing
changes, and the kernel log says `fsd: layout: ... files left in place under /dross-m2`. `aarch64/test-virtio.py
layout` runs it on a copy of hallow's folders, then boots the installed system's fsd on the result.

## Shipped programs and newer images

`tools/ship.py` writes what each shipped program and app list was built from beside it, as `NAME.source`: the commit
and its time. The image gives the launcher and tray lines `%image-time`, its own source's commit time. A shipped file
whose record is older than that, or that has none, is retired: init runs the image's launcher or tray, the launcher
starts the image's program and lists the image's apps, and the log says so once (`... is retired; ...`). Nothing is
deleted, and shipping a newer build brings it back. `aarch64/test-virtio.py shipped-age` checks init's side.

## What each platform ships

From `tools/app_catalog.py table`. The platforms are `cargo xtask image`'s: `deck` (Steam Deck), `indite` (Mac Pro
6,1), `five` (HiFive Unmatched), `aarch64` (QEMU virt and the OnePlus 6T), `hallow` (M2 MacBook Air); and `phone`, the
OnePlus touch shell (`phone/shell_image.py`, `aarch64/phone.py`), which carries native programs only until the phone has
a root to ship to. A cell says how the
app runs there: as a Dross program (`native`) or a Linux program (`linux`).

| App | deck | indite | five | aarch64 | hallow | phone |
| --- | --- | --- | --- | --- | --- | --- |
| Terminal (`oscar-term`) | linux | linux | linux | linux | linux | no |
| Notepad (`oscar-notepad`) | native | native | native | native | native | native |
| Scrawl (`oscar-scrawl`) | native | native | native | native | native | native |
| Recorder (`oscar-recorder`) | native | native | native | native | native | native |
| Six (`oscar-six`) | native | native | native | native | native | native |
| Oscar (`oscar-chat-gui`) | native | native | native | native | native | native |
| Lichess (`oscar-lichess`) | native | native | native | native | native | native |
| webb3 (`oscar-webb3`) | native | native | native | native | native | native |
| Rag (`oscar-rag`) | native | native | native | native | native | native |
| Python (`oscar-python`) | native | native | native | native | native | no |
| Every Control (`oscar-controls`) | native | native | native | native | native | native |
| GPS (`oscar-gps`) | native | native | native | native | native | native |
| Settings (`oscar-settings`) | native | native | native | native | native | native |
| Camera (`oscar-camera-view`) | native | native | native | native | native | native |
| Doom (`oscar-doom`) | linux | linux | linux | linux | linux | no |
| Quake (`oscar-quake`) | native | native | oscar-quakegl (linux) | oscar-quakegl (linux) | with `--agx` | no |
| Quake wgpu (`oscar-quake-session`) | native | native | native | no | no | no |
| Browser (`oscar-browser-window`) | no | no | no | with `--browser` | with `--browser` | no |
| Tray (`oscar-tray`) | native | native | no | native | native | no |
What isn't the catalog's own app, and why:

| App | Platform | Why |
| --- | --- | --- |
| Quake | five | No Vulkan yet: Cedar has no Vulkan driver, and the pinned RISC-V Mesa has no LLVM, so it has no lavapipe either. QuakeSpasm runs on r600 OpenGL in its place. |
| Quake | aarch64 | No Vulkan yet: the pinned AArch64 Mesa has no LLVM, so it has no lavapipe. QuakeSpasm runs on softpipe. |
| Quake | hallow | Native Quake renders on the AGX: every image with its owner (`--agx`) ships it, and hallow has no other Quake. |
| Quake wgpu | aarch64, hallow | Needs a hardware GPU: virt and the 6T have none for programs; hallow's AGX path is only in the native-GPU regression image. |
| Browser | deck, indite, five | Servo is built only for AArch64 so far. |
| Browser | aarch64, hallow | Servo is built outside the image (hours): it ships with `--browser ELF --browser-roots PEM`. |
| Tray | five | Not yet built or run for RISC-V. |
| Terminal, Doom | phone | Linux programs: the phone image has no Linux root yet. Six ships without its Linux helper. |
| Quake, Quake wgpu | phone | Need Vulkan or a GPU renderer for programs, which the phone image has none of yet. |
| Python | phone | Its interpreter is built by a script the phone builders don't run yet. |
| Browser | phone | Built outside the image; the phone builders take no `--browser` yet. |
| Tray | phone | The touch shell's own status bar (oscar-phone-status) is in its place. |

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
| Quake wgpu | native, gpud Vulkan | native, GLES through oscar-wgpu-service | absent | absent (only in the native-GPU regression image) |
| Browser | absent | absent | with `--browser`, on the CPU | with `--browser`, on the AGX with `--agx` |
| Rag | absent | absent | absent | absent |
| Tray | yes | absent | yes | yes |

The catalog keeps what each platform could run and records why for everything else. Two things changed for the user:
the M2 and AArch64 launchers now list from the catalog rather than the launcher's built-in list (the same apps; webb3's
window is 960x680 as elsewhere, and Oscar's command is `oscar-chat` as elsewhere), and Quake is named "Quake" everywhere,
with an audio stream where the platform has audio.
