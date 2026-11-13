# Quake (classic): Vulkan

The classic launcher entry uses vkQuake 1.37.0, as a program on Oscar. It renders with Vulkan in a normal window the window
server composes, and takes keyboard, mouse and gamepad. The source and license are in [PROVENANCE.md](PROVENANCE.md). The
game's data isn't here.

It is a native program, one binary per CPU architecture. It links no GPU driver: it loads the Vulkan driver module the
platform grants (`vulkan-driver`: Honeykrisp on the M2, RADV on the Mac Pro and the Deck; `../../toolchain/driver-module`)
through `dross-native-vulkan`. The older build, a Linux musl program on gpud's Mesa (`build-musl.sh`), remains for the
images that haven't moved yet.

The separate [Quake wgpu entry](../quake-wgpu/README.md) does not replace this engine's menu/save/load behavior.

## Build

    python3 build-native.py --arch aarch64        # or x86_64

This writes `toolchain/target/build/ARCH-unknown-dross/release/oscar-quake` (in `dross/`). It needs the native toolchain
(`toolchain/build.py`), Zig and `glslc`, and fetches the pinned Vulkan headers. Image builders build it with the rest of the
desktop (`desktop/gpu/build-m2.py --quake` for the M2).

## Ship

    python3 ../tools/ship.py oscar-quake --host MACHINE
    python3 ../tools/ship.py --data quake DIRECTORY --host MACHINE      # DIRECTORY holds pak0.pak (pak1.pak too)
    python3 ../tools/ship.py --apps --host MACHINE

The first replaces the program on a running machine; the next start uses it. `--data` puts the player's files in their
Quake folder, below.

## Data

The player's data, saves and `config.cfg` are in the folder `Quake` of their own files: `Quake/id1/pak0.pak`, and `pak1.pak`
for the full game, with names in lower case. The launcher makes the folder if it's missing and gives Quake that folder
alone (`folder:Quake` in apps.conf), as its base directory. Without `pak0.pak` the window says where to put it. Image
builders that make the user's files install the data there (`--quake-data`).

Quake's DOS releases keep these files in `resource.1`, an LHA archive that `bsdtar` reads, in capitals.

## Run

Open the launcher with Super-Space or a gamepad's Steam button, then type `quake` and press Enter, or tap Quake. Close the
window to quit. A desktop that asks for a timedemo gives the launcher `%demo=NAME` (`desktop.py --quake-demo`).

## How frames reach the window

`src/bin/oscar-quake/wsi.rs` is the engine's surface and swapchain: the driver has no window system. Each frame is drawn to
an ordinary GPU image, which the GPU copies into the window's native Memory, imported with VK_EXT_external_memory_host (at a
16 KiB-aligned alias on Honeykrisp; a CPU copy if import fails). A presenter thread waits for the copy's fence, gives the
window server the frame and waits for it to be done; the engine doesn't wait for either, and a frame that comes while the
last is still on its way is dropped. Every 10 s it logs `oscar-quake: timing ...`: frame interval, copy-fence and
window-server waits, frames shown and dropped. `platform/native.c` gives the engine the C library calls the native runtime
lacks and turns its direct `vk*` calls into calls through the driver's own entry points.

Controls are the game's. On a keyboard, the arrows move, Ctrl fires, Space jumps, Esc opens the menu and \` opens the console.
The gamepad's sticks move and look, and its right trigger fires.

Left out:

- Sound needs the launcher's `audio` stream from the shared audio service (`src/bin/oscar-quake/audio.rs`); without one the
  engine runs with `-nosound`.
- Looking with the mouse stops at the edge of the screen, and the pointer stays visible: the seat sends positions, kept on the
  screen, and not motion. Use the arrow keys or a stick to keep turning.
- Resizing and fullscreen: the window stays the size the launcher asks for, 960x600.
- Network play, music, key repeat for keys that don't type, and the clipboard.

## How it fits together

`platform/include/SDL.h` declares the SDL 2 calls the engine makes, and `platform/sdl.c` and `src/bin/oscar-quake/platform.rs`
implement them on a native window. `src/input.rs` turns window input into SDL's events.
Nothing on the GPU waits for the host: the swapchain's semaphores are signalled by submissions already made.

## Checks

    cargo test -p oscar-quake
    python3 ../../deck/test_wifi_builder.py
    ./test-qemu.py                                        # REMOTE=HOST:ABSOLUTE-DIRECTORY boots there, under KVM
    QUAKE_DATA=DIRECTORY ./test-qemu.py                   # with the player's id1/, which stays in ignored target/

These checks are of the Linux musl build. The host tests cover the arguments and the data check, key, pointer and gamepad translation, and message wrapping. The QEMU
test boots Oscar with the launcher and the CPU window server, drawing with Mesa's lavapipe, since QEMU has no GPU for RADV. The historical standalone runner
still defaults to 64 GiB (`MEM` overrides it); that is not a current runtime
minimum. Unixd's shared-memfd backing changed after those tests. Matching
current full-image close/reopen checks remain necessary. It has its
own made-up pak that reaches the console, so that it needs nothing of the player's.

It checks the missing-data message, a frame reaching the window, a typed command reaching the console, and closing the window:
the program ends and the desktop stays. With `QUAKE_DATA`, it also checks the demo being drawn, loading the map named `start`,
walking with a held key, turning with the mouse, both mouse buttons and the wheel.

On 2026-11-06 all of these passed on voyage under KVM (8 vCPUs, QEMU 10.0) with the made-up pak and with the shareware 1.06
`pak0.pak`, with lavapipe's ray queries in use. These are correctness checks on the CPU, and say nothing of the frame rate.

`oscar-vkcheck` now checks what this needs of gpud's DRM adapter on every boot of the Deck's image: empty submits, waiting for
idle and semaphores. `driver/client/test_sync_file.c` tests the adapter's sync files on a host.

The engine uses ray queries where the driver offers them, with `r_rtshadows` at its default of 2. On the Deck they hung the
graphics ring within seconds while gpud gave clients only the low half of the address space, as RADV's traversal rebuilds BVH
addresses in the high half: `results/deck-20261105-power/quake-f` and `quake-i`. gpud now has the high range, and
`oscar-raycheck` tests a ray query on every boot of the Deck's image. gpud reports a ring that stops making progress.
