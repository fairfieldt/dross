# Native Skia

`build.py` builds Ladybird's pinned Skia revision with its software rasterizer,
FreeType and PNG codecs. It authenticates the source and GN binary, applies the
Dross platform patch, and invokes the native SDK for x86_64, aarch64 or riscv64.
No Linux library is linked. The native semaphore uses the SDK's actual threads;
file mapping creates a read-only snapshot through the delegated filesystem and
native VM API.

```sh
python3 dross/desktop/ladybird/renderer/build.py --arch aarch64
LADYBIRD_SKIA_ARCHIVES="$PWD/dross/desktop/ladybird/target/skia/build-aarch64" \
  python3 dross/toolchain/build.py --arch aarch64 dross/desktop/ladybird/renderer/Cargo.toml
```

The probe checks raster pixels, FreeType text and cross-thread semaphore
synchronization. It passes native VMs on all three architectures. Evidence:
`results/ladybird/continuation/renderer/` and
`results/ladybird-oscar-rv64-20261123/large-image-skia/`.
These checks establish the raster backend; the browser integration is separate.
