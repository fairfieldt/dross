# pulldown-cmark

pulldown-cmark 0.13.6 from crates.io, MIT license (`LICENSE`), for Markdown in native programs.

Changes, all to build without `std`:

- Removed the HTML writer, the command, and the optional `serde` and `simd` features.
- `#![no_std]` with `alloc`: `std` paths became `core` or `alloc`, and each file imports what the prelude gave it.
- `BTreeMap` in place of `HashMap`, which needs `std`'s random state. Link labels compare case-insensitively either way.
- Upstream's tests are off here. `webb3/tests/markdown.rs` tests what webb3 uses.
