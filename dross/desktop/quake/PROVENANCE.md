# vkQuake

Upstream: https://github.com/Novum/vkQuake
Revision: 749b4fd43fe8b8554b34163dc9469c4a08a4def1 (tag 1.37.0)
Archive SHA-256: ae937ca7e9b49483ab3a3586346a91db408effe48a6c5f49f9df16af7549576c
Fetched from the GitHub source archive over HTTPS on 2026-11-05.
License: GPL-2.0-or-later; `vendor/vkQuake/LICENSE.txt` is upstream's. The file headers and the bundled libraries'
notices (`miniz`, `lodepng`, `stb_*`, `mkpak.c`) are kept as they came.

The retained files in `vendor/vkQuake` are unmodified, except those listed under "Modified" below. Omitted: `Windows/`, `Packaging/`, `Quake/mimalloc/`,
`Shaders/Compiled/`, the rest of `Misc/` apart from `vq_pak`, the Windows and macOS platform files and network drivers
(`pl_osx.m`, `pl_win.c`, `sys_sdl_win.c`, `net_win.c`, `net_wins.*`, `net_wipx.*`, `wsaerror.h`), and the Windows makefiles.

The engine meets Oscar in `platform/` and `src/bin/oscar-quake/`. These are new code here:

- `platform/include/SDL.h` and `platform/sdl.c`: the part of the SDL 2 interface vkQuake calls. It isn't SDL. Values the
  engine passes through match SDL 2's, whose headers are zlib-licensed; none of its code is here.
- `src/bin/oscar-quake/wsi.rs`: its Vulkan surface and swapchain, reaching the window's native Memory.
- `build.rs`: the source and shader lists of upstream's `meson.build`. It compiles shaders with `glslc`, not glslang, and
  writes what upstream's `bintoc` and `mkpak` write. Three defines stand in for edits: `main`, `vkCreateDevice`, and
  `USE_CRT_MALLOC` in place of mimalloc.

## Modified

The engine survives a lost GPU device (its owner restarting, as apple-agxd can): `platform/native.c` notices the loss
and keeps the frame going, and the engine then makes its Vulkan device and everything on it again between frames.
`vid_recreate` does the same on a healthy device. Each change is marked `oscar` in the file.

- `Quake/gl_vidsdl.c`: `VID_RecreateDevice`, which tears down and remakes the device and lists what is made again
  from what, and with a new Vulkan instance when the old physical device can make no device (RADV's, whose gpud
  connection ended with a gpud restart), stopping where the new device is lost too (to start again from the release at
  the next frame, rather than go on with memory that stands in for the device's, which RADV can't take in a buffer
  view); the `vid_recreate` command; the queue mutex is made once; a timestamp query pool that can't be made means
  no GPU times rather than an error.
- `Quake/gl_texmgr.c`, `gl_texmgr.h`: textures keep a copy of an in-memory source (`source_copy`), whose memory may not
  outlive loading, so that `TexMgr_ReloadImage` can read it; `TexMgr_ReleaseDevice` and `TexMgr_RecreateTextures`
  (skybox cubemaps from their face files, warp images empty); textures without a descriptor set yet are skipped when
  filters change. Fixed: a garbage texture's storage descriptor set was freed as its main one, freeing that twice.
- `Quake/gl_mesh.c`, `gl_model.h`: an alias model surface keeps what it uploaded (`upload`), and its buffers are made
  from that (`GLMesh_CreateBuffers`), at load and again on a new device; `GLMesh_ReleaseDevice`,
  `GLMesh_RecreateDevice`. The mesh mutex is made once.
- `Quake/r_brush.c`: `GL_ReleaseMapDevice` and `GL_RebuildMap`, which builds the map's GPU data again as `R_NewMap`
  does; lightmap descriptor sets are freed only if there are any; lightstyle textures name no source (they named the
  lightmap's data).
- `Quake/gl_rmisc.c`: `R_ReleaseDevice`; `R_NewMap` marks the map's GPU data made; the staging mutexes are made once.
- `Quake/gl_model.c`: freeing the map's models marks its GPU data gone.
- `Quake/r_part_fte.c`: `PScript_ReleaseDevice`.
- `Quake/r_passes.c`, `r_passes.h`: the warp render pass is made on its own (`R_CreateWarpRenderPass`), before the
  textures that need it.
- `Quake/glquake.h`: their declarations.

`Misc/vq_pak` is upstream's small pak, embedded in the program as upstream does: a console background with id Software's
logo, menu pictures, a default configuration and entity fixes for some maps. It comes with upstream's GPL tree, and upstream
doesn't list separate terms for it. It is the only art in this directory.

No game data is here. `pak0.pak`, `pak1.pak` and music are the player's: the program looks for them in the Quake folder
the launcher grants it, and neither the build nor an image fetches or includes them.

Built separately and not committed: Vulkan-Headers `vulkan-sdk-1.4.341.0` (Apache-2.0, fetched by `build-native.py` and checked
against its SHA-256), since vkQuake needs headers newer than any packaged here.
