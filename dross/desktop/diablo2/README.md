# Diablo II

The launcher's Diablo II is Redivivus, the 1.14d game rebuilt from source ([PROVENANCE.md](PROVENANCE.md)), as a native
Dross program. It draws with the game's own CPU renderer, so it needs no GPU, and runs wherever the source builds:
AArch64 and x86-64.

## Build

    ./build-native.py --arch aarch64        # or x86_64

This fetches the pinned source, builds `oscar-diablo2` with the native toolchain and prints its path. It needs Zig.
Image builders build it from the catalog (`../tools/app_catalog.py`).

## Ship

    python3 ../tools/ship.py oscar-diablo2 --host MACHINE
    python3 ../tools/ship.py --data diablo2 DIRECTORY --host MACHINE

The second command copies `DIRECTORY`, which holds the player's MPQ files, into their folder `Diablo2`.

## Data

The launcher grants the folder `Diablo2` at the root of the user's files, and nothing else of theirs. The game needs
`d2data.mpq`, `d2char.mpq`, `d2sfx.mpq`, `d2exp.mpq` and `patch_d2.mpq` there, about 840 MB; without one, the window
says which is missing. `d2music.mpq`, `d2xmusic.mpq`, `d2speech.mpq` and `d2xtalk.mpq` add music and speech. Characters
and settings are saved in the same folder.

## Left out

- Videos: the game skips them, so `d2video.mpq` and `d2xvideo.mpq` aren't used. They need FFmpeg.
- Multiplayer: the program has no network. Upstream's sockets calls fail as they do with no network.
- Holding the right mouse button, and hiding the system pointer over the game's own ([../sdl3](../sdl3/README.md)).

## How it fits together

`src/main.rs` opens the window, gives it to SDL ([../sdl3](../sdl3/README.md)) and calls the game's `main`. The game is
written for Win32, with upstream's own layer for that on POSIX (`Source/StormMac/Win32Posix`). `platform/posix.c` is the
POSIX under it that the native C library doesn't have, with files in `src/files.rs`.

## Scripted runs

With a file `script.txt` in the folder, the game takes its input from it, so a run needs nobody at the keyboard. Each line
is a time in milliseconds and an action: `5500 key Return`, `7500 click 400 308`, `13500 type Dross`,
`10000 shot /a.bmp`, `26000 exit 0` (upstream's `UserScript.cpp` has the rest).
