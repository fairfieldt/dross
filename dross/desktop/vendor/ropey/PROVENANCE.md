# ropey

ropey 1.6.1 from crates.io (`sha256 93411e420bcd1a75ddd1dc3caf18c23155eda2c090631a85af21ba19e97093b5`), MIT license
(`LICENSE.md`), for Six's text buffer.

Changes, all to build without `std`:

- `#![no_std]` with `alloc`: `std` paths became `core` or `alloc`, and each file imports what the prelude gave it.
- `Rope::from_reader` and `Rope::write_to`, which take `std::io`, are gone. Six reads and writes through dross's files.
- Upstream's tests, benches and examples are left out. `six/tests` tests what Six uses.

Six builds it with `default-features = false`, so that `\n` alone ends a line. `\r` is text, as it is to Vim, and a file's own
line endings are the buffer's business.

`src/lib.rs` also allows every lint, since this code isn't ours to tidy and a path dependency is linted like our own.
