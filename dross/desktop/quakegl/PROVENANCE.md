# QuakeSpasm

Upstream: https://github.com/sezero/quakespasm
Revision: e8795a79273f2823661727265d0617106e282bea (tag quakespasm-0.97.0)
Archive SHA-256: 1e5871c8c690dd26110c9231063d26ac110636e329baecef1663f2222c419584
Fetched from the GitHub source archive over HTTPS on 2026-11-06.
License: GPL-2.0-or-later; `vendor/quakespasm/LICENSE.txt` is upstream's. The file headers and the bundled libraries'
notices (`miniz`, `lodepng`, `stb_image_write`) are kept as they came.

The retained files in `vendor/quakespasm` are unmodified. Omitted: `Windows/`, `MacOSX/`, `Linux/`, `Misc/`, `Quakespasm.html`,
`Quakespasm-Music.txt`, and from `Quake/` the Windows, macOS and cross-build files (`pl_osx.m`, `pl_win.c`, `sys_sdl_win.c`,
`net_win.c`, `net_wins.*`, `net_wipx.*`, `wsaerror.h`, `Makefile.*`, `build_cross_*`, `detect.sh`).

The engine meets Oscar in `platform/` and `src/`, without a change to its files, and shares `../quake/platform/sdl.c` and
`../quake/src/bin/oscar-quake/platform.rs` with vkQuake. New code here:

- `platform/include/`: the SDL 2 declarations QuakeSpasm uses that vkQuake doesn't. It isn't SDL.
- `platform/gl.c` and `platform/gl-functions.h`: the OpenGL context on EGL, the frame's way to the window, and jumps from the
  OpenGL functions the engine calls by name to Mesa's, since Mesa without GLX has no libGL. These jumps are RISC-V assembly.
- `build.rs`: the source list of upstream's `Quake/Makefile`, without music codecs. One define stands in for an edit: `main`.

No game data is here. `pak0.pak` and `pak1.pak` are the player's. Upstream's optional `Quake/quakespasm.pak` (a console
background, a default configuration and entity fixes for some maps) is omitted too; the engine runs without it.
