# Native ICU and math

`build.py` compiles the pinned ICU 78.3 common and internationalization libraries,
embeds the authenticated complete little-endian ICU data, and compiles Ladybird's
original `AK/MathFunctions.cpp` against its exact LLVM-libc header revision.
All supported Dross architectures are little-endian. ICU's platform clock uses
native UTC; explicit locales and time zones retain the complete ICU data.

```sh
python3 dross/desktop/ladybird/unicode/build.py --arch riscv64 \
  --out dross/desktop/ladybird/target/unicode/riscv64
python3 dross/toolchain/build.py --arch riscv64 dross/desktop/ladybird/unicode/Cargo.toml
```

The native VM probe checks normalization, extended grapheme clusters, collation,
time-zone conversion, LLVM math edge cases and the C math functions needed by
Skia. It passes x86_64, aarch64 and riscv64. Exact commands, source manifests and
serial logs are in `results/ladybird/continuation/unicode/`.
