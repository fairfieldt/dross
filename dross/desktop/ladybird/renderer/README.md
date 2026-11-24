# Native Skia

`build.py` builds Ladybird's pinned Skia revision with its software rasterizer,
Ganesh GL backend, FreeType and PNG codecs. It authenticates the source and GN binary, applies the
Dross platform patch, and invokes the native SDK for x86_64, aarch64 or riscv64.
No Linux library is linked. The native semaphore uses the SDK's actual threads;
file mapping creates a read-only snapshot through the delegated filesystem and
native VM API.

```sh
python3 dross/desktop/ladybird/renderer/build.py --arch aarch64
python3 dross/desktop/ladybird/renderer/probe_build.py --arch aarch64
```

The original raster probe checks pixels, FreeType text and cross-thread semaphore
synchronization. Those checks passed native VMs on all three architectures. Evidence:
`results/ladybird/continuation/renderer/` and
`results/ladybird-oscar-rv64-20261123/large-image-skia/`.
These checks establish the raster backend; the browser integration is separate.

The extended probe also creates actual Ganesh render targets through the native
GL provider, draws text and rectangles, checks completed readback pixels over
three sizes, switches independent GL/GLES contexts, and repeats checked context
retirement. `probe_build.py` prepares the shared `toolchain/gl/provider.py`
provider and Skia from this checkout, then builds the locked native executable.
The ordinary catalog exposes it through `ship.py --test ladybird-skia-check`.
Without delegated GPU and driver grants the probe explicitly exercises software
Mesa; hardware runs require those grants and never fall back to software.
The compositor normally keeps raster Skia on machines without GPU grants. Its
`ladybird-test-ganesh=1` fixture bootstrap exercises the same Ganesh path in CPU VMs.
