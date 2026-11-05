# vkQuake

Upstream: https://github.com/Novum/vkQuake
Revision: 749b4fd43fe8b8554b34163dc9469c4a08a4def1 (tag 1.37.0)
Archive SHA-256: ae937ca7e9b49483ab3a3586346a91db408effe48a6c5f49f9df16af7549576c
Fetched from the GitHub source archive over HTTPS on 2026-11-05.
License: GPL-2.0-or-later; `vendor/vkQuake/LICENSE.txt` is upstream's. The file headers and the bundled libraries'
notices (`miniz`, `lodepng`, `stb_*`, `mkpak.c`) are kept as they came.

The retained files in `vendor/vkQuake` are unmodified. Omitted: `Windows/`, `Packaging/`, `Quake/mimalloc/`,
`Shaders/Compiled/`, the rest of `Misc/` apart from `vq_pak`, the Windows and macOS platform files and network drivers
(`pl_osx.m`, `pl_win.c`, `sys_sdl_win.c`, `net_win.c`, `net_wins.*`, `net_wipx.*`, `wsaerror.h`), and the Windows makefiles.

The engine meets Oscar in `platform/` and `src/bin/oscar-quake/`, without a change to its files. These are new code here:

- `platform/include/SDL.h` and `platform/sdl.c`: the part of the SDL 2 interface vkQuake calls. It isn't SDL. Values the
  engine passes through match SDL 2's, whose headers are zlib-licensed; none of its code is here.
- `src/bin/oscar-quake/wsi.rs`: its Vulkan surface and swapchain, reaching the window's native Memory.
- `build.rs`: the source and shader lists of upstream's `meson.build`. It compiles shaders with `glslc`, not glslang, and
  writes what upstream's `bintoc` and `mkpak` write. Three defines stand in for edits: `main`, `vkCreateDevice`, and
  `USE_CRT_MALLOC` in place of mimalloc.

`Misc/vq_pak` is upstream's small pak, embedded in the program as upstream does: a console background with id Software's
logo, menu pictures, a default configuration and entity fixes for some maps. It comes with upstream's GPL tree, and upstream
doesn't list separate terms for it. It is the only art in this directory.

No game data is here. `pak0.pak`, `pak1.pak` and music are the player's: the program looks for them in a directory it is
given, and neither the build nor an image fetches or includes them.

Built separately and not committed: Vulkan-Headers `vulkan-sdk-1.4.341.0` (Apache-2.0, fetched by `build-musl.sh` and checked
against its SHA-256), since vkQuake needs headers newer than any packaged here.

`test-qemu.py` fetches Alpine's `mesa-vulkan-swrast` 26.1.6 for the test image alone, checked against its SHA-256.
