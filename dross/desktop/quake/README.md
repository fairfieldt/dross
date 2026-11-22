# Quake: vkQuake

The launcher's Quake is vkQuake 1.37.0, Dross's one Quake on every platform. It is a native Dross program in a normal
window the window server composes, and takes keyboard, mouse and gamepad. It links no GPU driver: it loads the Vulkan
driver module the platform grants (Honeykrisp, RADV, ...) through `dross-native-vulkan`, so one binary per CPU
architecture runs on any of them. A platform without a Vulkan driver module leaves Quake out
(`../oscar/catalog.toml`). The source and license are in [PROVENANCE.md](PROVENANCE.md). The game's data isn't here.

## Build

    ./build-native.py --arch aarch64        # or x86_64

This builds `oscar-quake` with the native toolchain (`toolchain/build.py`) and prints its path,
`toolchain/target/build/ARCH-unknown-dross/release/oscar-quake`. It needs `glslc` and Zig, and fetches the pinned Vulkan
headers. Image builders build it from the catalog (`../tools/app_catalog.py`), `../gpu/build-m2.py --quake` builds it
for the M2.

## Ship

    python3 ../tools/ship.py oscar-quake --host MACHINE
    python3 ../tools/ship.py --data quake DIRECTORY --host MACHINE

The second command copies the contents of `DIRECTORY` into `Quake/id1`. Use the directory containing `pak0.pak` and,
for the full game, `pak1.pak`.

## Data

The data is the user's folder `Quake`, at the root of their files, with the names in lower case: `Quake/id1/pak0.pak`,
and `pak1.pak` for the full game. The launcher grants that folder alone (`folder:Quake`), and it is the engine's base
directory; the engine writes its configuration and saves there. Without `pak0.pak` the window says where to put it.
Image builders that make the user's files install the folder from `--quake-data` (`../APPS.md`, "App data").

Quake's DOS releases keep these files in `resource.1`, an LHA archive that `bsdtar` reads, in capitals.

## Run

Open the launcher with Super-Space or a gamepad's Steam button, then type `quake` and press Enter, or tap Quake. Close the
window to quit. The launcher gives it the Vulkan driver module and its own GPU connection, its folder, and an audio
stream where the platform has audio; without one it plays silent. The launcher's value `%demo=NAME` runs that timedemo
at start.

Controls are the game's. On a keyboard, the arrows move, Ctrl fires, Space jumps, Esc opens the menu and \` opens the console.
The gamepad's sticks move and look, and its right trigger fires.

Left out:

- Looking with the mouse stops at the edge of the screen, and the pointer stays visible: the seat sends positions, kept on the
  screen, and not motion. Use the arrow keys or a stick to keep turning.
- Network play, music, key repeat for keys that don't type, and the clipboard.

## How it fits together

`platform/include/SDL.h` declares the SDL 2 calls the engine makes, and `platform/sdl.c` and `src/bin/oscar-quake/platform.rs`
implement them on a native window. `src/input.rs` turns window input into SDL's events, and `src/bin/oscar-quake/audio.rs`
plays SDL's audio on the launcher's stream. `platform/native.c` gives the engine the C library calls the native runtime
lacks, with files in the granted folder (`src/bin/oscar-quake/files.rs`), and fills the engine's Vulkan function pointers
from the driver module.

`src/bin/oscar-quake/wsi.rs` is the engine's surface and swapchain, with no window system in Mesa. A presented image is
copied by the GPU into the window's native Memory, imported as a buffer as `oscar-vkdraw` does. The window server gets the
frame once the copy's fence is seen. Waits are bounded and a frame that finds the window still busy is dropped. Nothing on
the GPU waits for the host: semaphores are signalled by submissions already made.

## Checks

    cargo test -p oscar-quake

The host tests cover the arguments and the data check, key, pointer and gamepad translation, and message wrapping.

The engine uses ray queries where the driver offers them, with `r_rtshadows` at its default of 2. On the Deck they hung the
graphics ring within seconds while gpud gave clients only the low half of the address space, as RADV's traversal rebuilds BVH
addresses in the high half: `results/deck-20261105-power/quake-f` and `quake-i`. gpud now has the high range, and
`oscar-raycheck` tests a ray query on every boot of the Deck's image. gpud reports a ring that stops making progress.
