#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
# GPUD_ARCH=riscv64 builds for the Unmatched; the default stays x86-64.
arch=${GPUD_ARCH:-x86_64}
case "$arch" in
    x86_64) target=x86_64-unknown-linux-musl ;;
    riscv64) target=riscv64gc-unknown-linux-musl ;;
    *) echo "unknown GPUD_ARCH $arch" >&2; exit 2 ;;
esac
target_upper=$(printf %s "$target" | tr a-z- A-Z_)
target_lower=$(printf %s "$target" | tr - _)
mkdir -p target/gpud-musl/tools target/gpud-musl/bin
cat > target/gpud-musl/tools/cc <<'CC'
#!/bin/sh
for a in "$@"; do
    shift
    case "$a" in --target=*) ;; *) set -- "$@" "$a" ;; esac
done
exec zig cc -target ARCH-linux-musl "$@"
CC
sed -i.tmp "s/ARCH/$arch/" target/gpud-musl/tools/cc; rm target/gpud-musl/tools/cc.tmp
printf '#!/bin/sh\nexec zig ar "$@"\n' > target/gpud-musl/tools/ar
chmod +x target/gpud-musl/tools/cc target/gpud-musl/tools/ar
export "CC_$target_lower=$PWD/target/gpud-musl/tools/cc"
export "AR_$target_lower=$PWD/target/gpud-musl/tools/ar"
export "CARGO_TARGET_${target_upper}_LINKER=rust-lld"
export "CARGO_TARGET_${target_upper}_RUSTFLAGS=-C target-feature=+crt-static -C link-self-contained=yes"
cargo build --release --target "$target" --target-dir target/gpud-musl -p gpud
objcopy="$(rustc --print sysroot)/lib/rustlib/$(rustc -vV | sed -n 's/^host: //p')/bin/llvm-objcopy"
for binary in gpud gpud-dev gpud-devctl; do
    "$objcopy" --strip-all "target/gpud-musl/$target/release/$binary" "target/gpud-musl/bin/$binary.tmp"
    mv "target/gpud-musl/bin/$binary.tmp" "target/gpud-musl/bin/$binary"
    shasum -a 256 "target/gpud-musl/bin/$binary"
done
