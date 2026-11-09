# Quake (classic): Vulkan

The classic launcher entry uses vkQuake 1.37.0, as a program on Oscar. It renders with Vulkan through Mesa and gpud, in a normal window the
window server composes, and takes keyboard, mouse and gamepad. It runs under dross's Linux compatibility layer as a
dynamic musl program. The source and license are in [PROVENANCE.md](PROVENANCE.md). The game's data isn't here.

The separate [Quake wgpu entry](../quake-wgpu/README.md) does not replace this
engine's menu/save/load behavior. Packaged games are silent.

## Build

    ./build-musl.sh

This writes `../target/quake-musl/bin/oscar-quake`. It needs Rust's musl target, Zig and `glslc`. It fetches the pinned Mesa
packages (`deck/fetch-mesa.py`) to link against and the pinned Vulkan headers. `deck/build-desktop.py` builds it and adds it
to the Deck's image, and `tools/ship.py oscar-quake` sends it to a machine with `/oscar`.

## Data

Put the data in `/root/quake`, with the names in lower case: `/root/quake/id1/pak0.pak`, and `pak1.pak` for the full game.
The launcher's value `%quake=DIRECTORY` names another directory; nothing else changes. Without `pak0.pak` the window says
where to put it. The engine writes its configuration and saves beside the data, so the directory should be writable.

Quake's DOS releases keep these files in `resource.1`, an LHA archive that `bsdtar` reads, in capitals.

On the Deck, its root is in RAM and too small for the data, so the data goes on the boot stick's ext4 partition, mounted at
`/data`: put it in `quake/id1/` there. `deck/build-desktop.py --data` mounts it and gives the launcher `%quake=/data/quake`.

## Run

Open the launcher with Super-Space or a gamepad's Steam button, then type `quake` and press Enter, or tap Quake. Close the
window to quit. The launcher needs `@module/oscar-quake=module/oscar-quake`, and the session's graphics values
`%LD_LIBRARY_PATH`, `%LD_PRELOAD` and `%VK_DRIVER_FILES`, and the launcher a gpud channel, `@NAME=gpu`.

Controls are the game's. On a keyboard, the arrows move, Ctrl fires, Space jumps, Esc opens the menu and \` opens the console.
The gamepad's sticks move and look, and its right trigger fires.

Left out:

- Sound: `audiod` plays finite clips rather than a stream, and only on the Mac Pro's codec, so the engine runs with `-nosound`.
- Looking with the mouse stops at the edge of the screen, and the pointer stays visible: the seat sends positions, kept on the
  screen, and not motion. Use the arrow keys or a stick to keep turning.
- Resizing and fullscreen: the window stays the size the launcher asks for, 960x600.
- Network play, music, key repeat for keys that don't type, and the clipboard.

## How it fits together

`platform/include/SDL.h` declares the SDL 2 calls the engine makes, and `platform/sdl.c` and `src/bin/oscar-quake/platform.rs`
implement them on a native window. `src/input.rs` turns window input into SDL's events.

`src/bin/oscar-quake/wsi.rs` is the engine's surface and swapchain, with no window system in Mesa. It takes those functions
when the engine looks them up and leaves the rest to the Vulkan loader. A presented image is copied by the GPU into the
window's native Memory, imported as a buffer as `oscar-vkdraw` does. The window server gets the frame once the copy's fence
is seen. The next frame waits at most 500 ms for that and 100 ms for the server, and a frame that finds the window still
busy is dropped. Nothing on the GPU waits for the host: semaphores are signalled by submissions already made.

## Checks

    cargo test -p oscar-quake
    python3 ../../deck/test_wifi_builder.py
    ./test-qemu.py                                        # REMOTE=HOST:ABSOLUTE-DIRECTORY boots there, under KVM
    QUAKE_DATA=DIRECTORY ./test-qemu.py                   # with the player's id1/, which stays in ignored target/

The host tests cover the arguments and the data check, key, pointer and gamepad translation, and message wrapping. The QEMU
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
