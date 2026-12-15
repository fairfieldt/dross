# SDL 3 for native programs

`oscar-sdl3` is upstream SDL, built from the source `upstream.json` pins (`fetch.py` gets it through
`../../tools/pinned.py`), with Dross's own video and audio drivers on SDL's hooks for a private platform. No SDL source is
changed or kept here.

| File | What |
| --- | --- |
| `build.rs` | The SDL directories that are built, and the native C compiler |
| `platform/SDL_build_config_private.h` | What SDL is told the platform has |
| `platform/SDL_drossvideo.c`, `src/window.rs`, `src/input.rs` | One window: its frames, and its input as SDL's events |
| `platform/SDL_drossaudio.c`, `src/audio.rs` | Playback on the launcher's `audio-view`: 48 kHz 16-bit stereo |
| `platform/SDL_drosslibc.c` | What the native C library lacks |

A program calls `oscar_sdl3::install(window)` before it calls SDL, and `install_audio(view)` if it was given one. Its own
`build.rs` gets SDL's headers as `DEP_SDL3_INCLUDE`. `OSCAR_SDL3_SOURCE` is the directory `fetch.py` prints.

Left out: OpenGL and Vulkan windows, a second window, game controllers, recording, the clipboard, and `SDL_LoadObject`.
The window server has no hidden pointer, and tells a program of a right click but not of its release, so SDL sees the
right button go down and up at once.

`cargo test -p oscar-sdl3` checks the input translation.
