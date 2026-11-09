# Prototype inputs

The fetch script pins these archives and verifies SHA-256 before extraction:

| Input | Source | SHA-256 |
| --- | --- | --- |
| Mesa 26.1.6 | https://archive.mesa3d.org/mesa-26.1.6.tar.xz | `5296b88a0f1e012e2cb9ada150a2bbadf728ca81e5a4fb2ab43c83a4d2158606` |
| libdrm 2.4.131 | https://dri.freedesktop.org/libdrm/libdrm-2.4.131.tar.xz | `45ba9983b51c896406a3d654de81d313b953b76e6391e2797073d543c5f617d5` |
| glslang 16.6.0 (host tool) | https://codeload.github.com/KhronosGroup/glslang/tar.gz/refs/tags/16.6.0 | `9c09b901149c729df745057dafa815278aaa101b84d2b6e14f16a42de52f97f2` |

Mesa and libdrm retain their upstream per-file licenses in the extracted source. glslang is only used on the build host. The patches select native platform behavior, build a static RADV library, retain DRM wire types, and disable unsupported CPU profiling and external CLRX invocation. They do not replace shader compilation with test output.

Zig **0.14.1** supplies Clang, C type headers, selected pure musl routines and selected libc++ sources. The build rejects another version. See the copied `../c-runtime/vendor/musl-COPYRIGHT`, `libcxx-LICENSE.TXT` and `libcxxabi-LICENSE.TXT`. The C++ build writes per-source SHA-256 identities to `target/native-graphics/cxx/sources.json`; the C archive build writes its source list to its Cargo output directory. These files supplement the pinned distribution version.

Nanoprintf is vendored at upstream commit **bebaecbeaf430e36a2d30d31a2fed4e098388c93** from https://github.com/charlesnicholson/nanoprintf. Its header and dual Unlicense/0BSD license are retained under `../c-runtime/vendor/nanoprintf/`. It supplies variadic C formatting without importing musl's FILE internals.

The Rust `libm` dependency is pinned by the checked-in Cargo lockfiles. New runtime code is MIT licensed; imported routines retain their own licenses.
