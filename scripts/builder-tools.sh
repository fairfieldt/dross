#!/usr/bin/env bash
# Installs the pinned build tools a Linux builder needs (dross/platforms.toml [builders]), without root, in
# ~/claude-work/dross-tools or the folder given: rustup with the two Rust toolchains and their targets, Zig, and the
# env.sh a builder's `setup` sources. The pins are .webb3/setup.sh's, read from it, so a task VM and a builder get the
# same tools. Safe to run again; delete the folder to remove everything it installed.
#
#   scripts/builder-tools.sh [FOLDER]
#
# Not installed here (the builder's own packages, as .webb3/setup.sh lists them): QEMU, clang, glslc, meson, ninja.
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
root=${1:-$HOME/claude-work/dross-tools}
pin() { sed -n "s/^$1=\([^ ]*\).*/\1/p" "$here/.webb3/setup.sh" | head -1; }
RUSTUP_VERSION=$(pin RUSTUP_VERSION)
RUSTUP_SHA256=$(pin RUSTUP_SHA256)
RUST_STABLE=$(pin RUST_STABLE)
RUST_NIGHTLY=$(pin RUST_NIGHTLY)
ZIG_VERSION=$(pin ZIG_VERSION)
ZIG_SHA256=$(pin ZIG_SHA256)
for value in "$RUSTUP_VERSION" "$RUSTUP_SHA256" "$RUST_STABLE" "$RUST_NIGHTLY" "$ZIG_VERSION" "$ZIG_SHA256"; do
    [ -n "$value" ] || { echo "a pin is missing from .webb3/setup.sh" >&2; exit 1; }
done
[ "$(uname -sm)" = "Linux x86_64" ] || { echo "builder-tools.sh installs x86_64 Linux tools" >&2; exit 1; }

mkdir -p "$root/bin" "$root/gbin"
export RUSTUP_HOME=$root/rustup CARGO_HOME=$root/cargo
export PATH=$root/bin:$CARGO_HOME/bin:$PATH

if [ ! -x "$CARGO_HOME/bin/rustup" ]; then
    tmp=$(mktemp -d)
    curl -sSfL --retry 5 -o "$tmp/rustup-init" \
        "https://static.rust-lang.org/rustup/archive/$RUSTUP_VERSION/x86_64-unknown-linux-gnu/rustup-init"
    echo "$RUSTUP_SHA256  $tmp/rustup-init" | sha256sum -c -
    chmod +x "$tmp/rustup-init"
    "$tmp/rustup-init" -y -q --no-modify-path --profile minimal --default-toolchain none
    rm -rf "$tmp"
fi
# The targets every image build names. The 32-bit x86 native ones are custom specs built with -Zbuild-std from
# rust-src; its Linux programs (unix/build.py --arch i586) use Rust's own i586-unknown-linux-musl.
targets=x86_64-unknown-none,x86_64-unknown-uefi,x86_64-unknown-linux-musl,aarch64-unknown-none,aarch64-unknown-none-softfloat,aarch64-unknown-linux-musl,riscv64gc-unknown-none-elf,riscv64gc-unknown-linux-musl,i586-unknown-linux-musl
# rustc-dev is in the browser engine's rust-toolchain.toml: without it rustup downloads it in the middle of a build.
rustup toolchain install --profile minimal "$RUST_STABLE" --component rust-src,llvm-tools,rustfmt,clippy,rustc-dev --target "$targets"
rustup default "$RUST_STABLE"
rustup toolchain install --profile minimal "$RUST_NIGHTLY" --component rust-src \
    --target x86_64-unknown-none,aarch64-unknown-none,aarch64-unknown-none-softfloat,riscv64gc-unknown-none-elf,riscv64gc-unknown-linux-musl
# llvm-strip and llvm-objcopy from Rust's llvm-tools (netstack3, desktop/gpu, the boot images).
for tool in llvm-strip llvm-objcopy; do
    ln -sf "$(rustc --print sysroot)/lib/rustlib/x86_64-unknown-linux-gnu/bin/$tool" "$root/bin/$tool"
done

if [ ! -x "$root/zig-$ZIG_VERSION/zig" ]; then
    tmp=$(mktemp -d)
    curl -sSfL --retry 5 -o "$tmp/zig.tar.xz" "https://ziglang.org/download/$ZIG_VERSION/zig-x86_64-linux-$ZIG_VERSION.tar.xz"
    echo "$ZIG_SHA256  $tmp/zig.tar.xz" | sha256sum -c -
    tar -xJf "$tmp/zig.tar.xz" -C "$tmp"
    rm -rf "$root/zig-$ZIG_VERSION"
    mv "$tmp/zig-x86_64-linux-$ZIG_VERSION" "$root/zig-$ZIG_VERSION"
    rm -rf "$tmp"
fi
ln -sf "$root/zig-$ZIG_VERSION/zig" "$root/bin/zig"
# platforms.toml puts gbin on PATH for glslc: the builder's own package, where it has one.
if command -v glslc >/dev/null; then
    ln -sf "$(command -v glslc)" "$root/gbin/glslc"
fi

cat > "$root/env.sh" <<EOF
# dross's pinned build tools (scripts/builder-tools.sh): source this before a build.
export RUSTUP_HOME=$root/rustup
export CARGO_HOME=$root/cargo
export PATH=$root/bin:$root/cargo/bin:\$PATH
EOF

echo "installed in $root:"
rustc --version
rustc "+$RUST_NIGHTLY" --version
zig version
