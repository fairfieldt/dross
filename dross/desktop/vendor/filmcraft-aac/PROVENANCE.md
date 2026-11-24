# FilmCraft AAC-LC decoder

Oscar uses the AAC decoder and bit reader from [FilmCraft v0.9.0](https://github.com/storytold/filmcraft/tree/4a69a038d32761f604b3c7e4845b21fb40b3cbe4/crates/aac). The upstream MIT and Apache 2.0 licenses are included.

The decoder, transform, configuration parser, Huffman tables, and their unit tests come from `crates/aac/src`. The bit reader and writer come from `crates/bitstream/src/lib.rs`. The encoder and the independent video framing utilities are omitted. The reader uses `core` and the tables use `alloc`, `spin::Once`, and the `num-traits` implementation of floating-point math with `libm`. Resetting playback also resets the noise generator and the detected SBR flag so replay starts in the original decoder state.
