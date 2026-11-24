# Native dependencies

The pinned archives and patches build with the Dross SDK on x86_64, aarch64 and
riscv64. Upstream Ladybird's vcpkg pins supply the source versions and SHA-512
checksums. No Linux runtime or host libraries are linked. Build Skia/FreeType
(`../renderer/build.py`) and ICU (`../unicode/build.py`) for the same architecture
first, then run:

```sh
python3 dross/desktop/ladybird/native-deps/build.py --arch aarch64
python3 dross/desktop/ladybird/native-deps/protocols.py --arch aarch64 \
  --native-deps-manifest dross/desktop/ladybird/target/native-deps/aarch64/build.json \
  --out dross/desktop/ladybird/target/protocols/aarch64
python3 dross/toolchain/build.py --arch aarch64 dross/desktop/ladybird/native-deps/Cargo.toml
```

The build produces the browser's font, compression, TLS, public-suffix, image and
media dependencies. FFmpeg uses the upstream-selected audio/video codecs with
native threads, clocks, entropy and delegated file streams. AVIF uses dav1d;
JPEG XL remains the original Rust decoder in the isolated ImageDecoder service.
ANGLE contributes declarations for the software browser build, not a WebGL GPU
implementation. OpenSSL receives genuine kernel entropy and uses native FILE and
Memory BIOs. TLS verification stays enabled.

Native VMs on all three architectures pass trusted/untrusted TLS memory-BIO
handshakes, entropy and hashing, text shaping, PNG, Brotli/Zstd round trips,
public-suffix checks, lossless WebP, an independently checked AVIF pixel, Opus
encoding and independent FFmpeg decoding. The protocol probe additionally checks
real HPACK, dynamic QPACK, HKDF and OpenSSL QUIC-session integration.

Evidence is in the primary checkout's
`results/ladybird/continuation/dependencies/codecs-vm-{x86,arm-v2,rv}` and
`results/ladybird/full-native/protocol-probe-vm-*`. These library checks are
separate from the live network worker and full browser VM acceptance.
