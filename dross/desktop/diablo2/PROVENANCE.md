# Where this comes from

The game is [Redivivus](https://github.com/jaenster/redivivus), Diablo II: Lord of Destruction 1.14d rebuilt as C++ source,
under the MIT license. `upstream.json` pins the commit and its archive's SHA-256, and `fetch.py` unpacks it in this
checkout's `target/`. The source isn't kept here. It holds no game data: the player's own MPQ files are needed, and
belong in no image, commit or log.

SDL 3 is [../sdl3](../sdl3/README.md)'s, under the zlib license.

## Changes

`fetch.py` makes these as it unpacks the source, and stops if a place isn't as expected:

- `d2_platform.h`: `AtlThrowImpl` traps instead of throwing. Native programs are built without C++ exceptions, and the
  game's Linux build never catches this one.
- `KernelMemory.cpp`: what is mapped is asked of the kernel (`src/memory.rs`), not read from `/proc/self/maps`. The game
  halts on a quest function it can't see mapped.
- `KernelThreads.cpp`: `Sleep(0)` sleeps a millisecond. The game waits for its next tick, 25 a second, in loops of them.
- `SkillsServer.cpp`, `QUESTS.inline.h`, `PlayerMsg.inline.h`: three `inline` functions that other files call are marked
  `used`. An optimised build otherwise leaves them out of the file that defines them.
- `Env.cpp`: the table of how long rain's four phases last gets its last two numbers. The game reads all four, and past
  the end of the table found a zero, which ended it with a divide error on x86 as the first rain faded.

`build.rs` has the source lists and definitions of upstream's `cmake/linux-modern.cmake`, which are to be compared when
the pin moves. `platform/prelude.h` and `platform/include/execinfo.h` stand in for what glibc's and libstdc++'s headers
give that build.
