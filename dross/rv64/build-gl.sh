#!/bin/sh
# The Unmatched's OpenGL bundle: Unix server, gpud, Mesa r600 and the acceptance
# program as boot modules for the rv-desktop image. Mesa comes from
# desktop/gpu/build-mesa-rv64.sh, built once; MESA points at its install root.
# ROOTFS names a RISC-V musl root (from unix/build.py) to take the loader from.
# The acceptance program links Mesa's libraries and the Oscar window library.
set -eu
cd "$(dirname "$0")/.."
: "${MESA:?set MESA to the Mesa install root, holding usr/lib}"
: "${ROOTFS:?set ROOTFS to a riscv64 rootfs.tar holding lib/ld-musl-riscv64.so.1}"
output=target/rv64-gl
mkdir -p "$output/root/usr/lib" "$output/root/lib"
./rv64/build.sh rv-desktop
CC_riscv64gc_unknown_none_elf=${CC_riscv64gc_unknown_none_elf:-$(brew --prefix llvm)/bin/clang} \
AR_riscv64gc_unknown_none_elf=${AR_riscv64gc_unknown_none_elf:-$(brew --prefix llvm)/bin/llvm-ar} \
    cargo build --release --target riscv64gc-unknown-none-elf -p dross-unixd --config profile.release.debug=0
python3 toolchain/build.py --arch riscv64 ../driver/gpud/Cargo.toml --bin gpud
python3 rv64/module.py toolchain/target/build/riscv64-unknown-dross/release/gpud "$output/gpud.elf"
CC='zig cc -target riscv64-linux-musl' ../driver/client/build.sh "$PWD/$output/client" >/dev/null
for lib in libgallium-25.1.9.so libEGL.so.1 libGLESv2.so.2 libdrm.so.2 libz.so.1 libgbm.so.1; do
    [ -e "$MESA/usr/lib/$lib" ] && cp -L "$MESA/usr/lib/$lib" "$output/root/usr/lib/$lib"
done
cp "$output/client/libgpud_drm.so" "$output/root/usr/lib/libgpud_drm.so"
tar -xf "$ROOTFS" -C "$output/root" lib/ld-musl-riscv64.so.1 2>/dev/null ||
    tar -xf "$ROOTFS" -C "$output/root" ./lib/ld-musl-riscv64.so.1
COPYFILE_DISABLE=1 tar --format=ustar -cf "$output/rootfs.tar" -C "$output/root" .
cat > "$output/rust-cc" <<'CC'
#!/bin/sh
for a in "$@"; do
    shift
    case "$a" in --target=*) ;; *) set -- "$@" "$a" ;; esac
done
exec zig cc -target riscv64-linux-musl "$@"
CC
chmod +x "$output/rust-cc"
CC_riscv64gc_unknown_linux_musl="$PWD/$output/rust-cc" \
    cargo build --manifest-path desktop/Cargo.toml --release --target riscv64gc-unknown-linux-musl \
    --config profile.release.debug=0 -p oscar-glwindow -p oscar-windowd-gl
WINDOWD=$output/oscar-windowd-gl
zig cc -target riscv64-linux-musl -O2 -s desktop/windowd-gl/main.c \
    desktop/target/riscv64gc-unknown-linux-musl/release/liboscar_windowd_gl.a \
    "$(rustc --print sysroot)/lib/rustlib/riscv64gc-unknown-linux-musl/lib/self-contained/libunwind.a" \
    -L"$MESA/usr/lib" -lEGL -lGLESv2 -ldl -o "$WINDOWD"
GLCHECK=$output/oscar-glcheck
zig cc -target riscv64-linux-musl -O2 -s -DOSCAR_WINDOW -I"$MESA/usr/include" desktop/gpu/glcheck/oscar-glcheck.c \
    desktop/target/riscv64gc-unknown-linux-musl/release/liboscar_glwindow.a \
    "$(rustc --print sysroot)/lib/rustlib/riscv64gc-unknown-linux-musl/lib/self-contained/libunwind.a" \
    -L"$MESA/usr/lib" -lEGL -lGLESv2 -o "$GLCHECK"
python3 rv64/module.py target/riscv64gc-unknown-none-elf/release/unixd "$output/unixd.elf"
python3 rv64/pack.py --external-entropy "$output/bundle" \
    init=target/rv64-modules/rv-desktop.elf \
    unixd="$output/unixd.elf" \
    rootfs.tar="$output/rootfs.tar" \
    gpud="$output/gpud.elf" \
    oscar-glcheck="$GLCHECK" \
    oscar-windowd-gl="$WINDOWD"
ls -la "$output/bundle" target/dross-rv64-rv-desktop.Image
