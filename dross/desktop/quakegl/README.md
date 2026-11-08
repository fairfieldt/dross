# Quake (classic): OpenGL

QuakeSpasm 0.97.0 runs on the HiFive Unmatched with Cedar/r600 GLES/OpenGL,
and on AArch64 QEMU with Mesa softpipe. Cedar has no Vulkan backend. It is
separate from [vkQuake](../quake/README.md), the classic engine on Mac/Deck.
The source and license are in [PROVENANCE.md](PROVENANCE.md). The game's data is not included.

The distinct [Quake wgpu entry](../quake-wgpu/README.md) uses a different frontend
and local server; it does not replace classic Quake on ARM/software profiles.
Both packaged paths are silent.

## Build

    python3 unix/build.py --arch riscv64            # from dross/, once
    MESA=DIRECTORY QUAKE_DATA=DIRECTORY/id1 python3 rv64/build-desktop.py

`MESA` is what `../gpu/build-mesa-rv64.sh` installs, with Mesa's headers in `usr/include`. `QUAKE_DATA` holds `pak0.pak`. This writes the
whole desktop as `target/rv64-gl/desktop-bundle`, which holds your data, so keep it private.
For ARM use [the AArch64 full builder](../../aarch64/README.md), which supplies
`DROSS_LINUX_ARCH=aarch64`, the matching Mesa SDK and musl loader. Do not use
RV executables or another checkout's targets as dependencies.

## Run

From `dross/`, in the board's queue:

    python3 rv64/run-unmatched.py target/dross-rv64-rv-desktop.Image --initrd target/rv64-gl/desktop-bundle \
        --port /dev/cu.usbserial-211201 --log LOG --expect 'native terminal ready' --live

Open the launcher with Super-Space, then type `quake` and press Enter. It opens in a 640x400 window, playing its demos. Controls are the
game's: the arrows move, Ctrl fires, Space jumps, Esc opens the menu and \` opens the console. Close the window to quit.

Left out, as in `../quake`: sound, music, resizing and network play, and looking with the mouse stops at the edge of the screen.

## How it fits together

`platform/gl.c` gives the engine a compatibility context on EGL, in a pbuffer as Mesa has no window system here. After each frame
the GPU flips it, `glReadPixels` reads it into the window's native Memory, and the window server takes it from there. A frame that
finds the window server still busy is dropped. `../quake/platform/sdl.c` and `../quake/src/bin/oscar-quake/platform.rs` do the rest.

## Checks

    python3 rv64/build-desktop.py --test                       # from dross/, with MESA and QUAKE_DATA
    python3 desktop/quakegl/test-qemu.py RESULTS               # on voyage, RV64 QEMU, everything on softpipe
    python3 desktop/quakegl/test-qemu.py RESULTS --board       # in the board's queue: Cedar

The QEMU run leaves its image and bundle in `/storage/work/rv64-quake/RESULTS-NAME` on voyage. Retire that with `scripts/retire-scratch.py`,
with `--drop` for the two files: the bundle holds the player's data. Both start it from the launcher, and check the renderer's name, the timedemo's result, a typed command reaching the console, loading a map, walking with a held key,
turning with the pointer, both buttons and the wheel, what scanout shows, closing the window, and that Ctrl-D gives everything back. Input comes by serial and
goes in through the seat: rv-desktop's `SeatLines`, with a `seat-test` module. A physical keyboard and mouse reach the same channel from USB.

## Measured on the board

`results/rv64-quake-20261106/`, 2026-11-06, shareware 1.06 `timedemo demo1`, 969 frames, 640x400. Cedar was left at ATOM's default clocks,
650 MHz engine and 500 MHz memory, as the log reports; they weren't sampled during the runs.

These were before the OpenGL compositor and the launcher, with rv-desktop starting Quake itself at 5735b0e4: 24.5 fps (`final-1`). Earlier builds with light accounting in them gave 24.9 and 25.9 fps (`board-1` at 6d6781f8,
`board-2-t2` at 4b3f06de), and 23.9 fps with the full accounting (`m-plain` at 8c0c9bec).

Where about 44 ms of an average frame goes (`m-plain`, with `measuring.patch`):

| Part | ms | How it's separated |
|---|---|---|
| Game logic and the engine's own scene walk | 1.8 | `m-noop-t1`: OpenGL replaced with empty functions, 565.7 fps. Buffer and shader calls still reach Mesa |
| Mesa on the CPU | about 21 | time between swaps and in `glFinish`, less the above and less `ioctl` time |
| gpud's interface and the GPU | about 14 | `ioctl` time: 3.0 in the command stream call, 10.2 waiting for the GPU. gpud's CPU isn't split from the GPU inside the wait |
| Reading the frame back, flipped | about 8 | `glReadPixels`, less `ioctl`, averaged over all frames: 12 per frame shown |

Not all frames reach the window. 63% found it free, so about 14 frames a second are shown (`m-plain`). A window server's acknowledgement took
22 ms on average (`m-ack`, sampled every 8th frame shown, which itself lowers the rate to 22.7 fps). At 960x600 the timedemo gives 20.0 fps
and only 29% of frames are shown, 5.8 a second (`m-large`), which is why the window is 640x400. All of this is through the window server on the CPU;
the GL compositor isn't in these numbers.
