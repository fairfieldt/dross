#!/usr/bin/env bash
# Environment image setup for dross task VMs (webb3: .webb3/project.toml, vm.setup).
# Runs once per image, as `agent`, in /work/dross, with the internet reachable. Safe to run again.
#
# Installs what dross's builds and host tests need, the same tools voyage's ~/claude-work/dross-tools
# provides (Rust 1.99.1, nightly-2026-11-01, Zig 0.14.1, glslc, llvm-strip), plus QEMU and firmware,
# then warms the caches: cargo fetch, the host tests' builds and the x86 QEMU image.
set -euo pipefail
cd "$(dirname "$0")/.."
repo=$PWD
step() { printf '\n== %s (%s)\n' "$*" "$(date -u +%H:%M:%S)"; }

# --- Pins. Change one here and the image is rebuilt (vm.inputs names this file).
# Debian packages: the dated snapshot the base image was built from (its manifest's debianSnapshot),
# so every package version is fixed and matches the base's libraries.
DEBIAN_SNAPSHOT=20261113T000000Z
# rustup-init from static.rust-lang.org; SHA-256 from its .sha256 beside it.
RUSTUP_VERSION=1.29.3
RUSTUP_SHA256=b1c8cb14e30889e7e2999e6b69e62d9e9b9ffc0f4df8180564d306d9680e6c55
# Rust toolchains, as on voyage (dross-tools/setup.sh); rustup checks each against its channel manifest.
RUST_STABLE=1.99.1
RUST_NIGHTLY=nightly-2026-11-01          # dross/netstack3/rust-toolchain.toml
# Zig from ziglang.org; SHA-256 from https://ziglang.org/download/index.json. toolchain/mesa/build.py requires 0.14.1.
ZIG_VERSION=0.14.1
ZIG_SHA256=24aeeec8af16c381934a6cd7d95c807a8cb2cf7df9fa40d359aa884195c4716c

step "apt packages from snapshot.debian.org/archive/debian/$DEBIAN_SNAPSHOT"
sudo tee /etc/apt/sources.list.d/debian.sources >/dev/null <<EOF
# dross's environment image pins Debian to the base image's snapshot (.webb3/setup.sh).
Types: deb
URIs: https://snapshot.debian.org/archive/debian/$DEBIAN_SNAPSHOT
Suites: testing
Components: main
Signed-By: /usr/share/keyrings/debian-archive-keyring.gpg
Check-Valid-Until: no
EOF
sudo rm -f /etc/apt/sources.list
sudo apt-get -o Acquire::Retries=5 update -q
packages=(
    # QEMU for the x86, AArch64 and RV64 profiles, and their firmware
    qemu-system-x86 qemu-system-arm qemu-system-riscv qemu-utils ovmf qemu-efi-aarch64 opensbi u-boot-qemu
    # shaders (glslc, as dross-tools' glslc deb), LLVM tools and C
    glslc glslang-tools spirv-tools clang lld llvm libclang-dev
    # Mesa and other C builds (toolchain/mesa, desktop/gpu, sqlite's tclsh)
    meson ninja-build cmake flex bison tcl python3-venv python3-pip python3-mako python3-yaml
    # Python modules the image scripts import
    python3-pil python3-cairosvg
    # disk images, FAT ESPs, device trees, archives
    mtools dosfstools e2fsprogs fdisk gdisk device-tree-compiler u-boot-tools cpio xz-utils zstd unzip rsync file bc socat
)
sudo DEBIAN_FRONTEND=noninteractive apt-get -o Acquire::Retries=5 install -y -q --no-install-recommends "${packages[@]}"
sudo apt-get clean
sudo usermod -aG kvm "$(id -un)"   # the base image already does; QEMU needs /dev/kvm

step "rustup $RUSTUP_VERSION, Rust $RUST_STABLE and $RUST_NIGHTLY"
export PATH=$HOME/.cargo/bin:$HOME/.local/bin:$PATH
if ! command -v rustup >/dev/null; then
    tmp=$(mktemp -d)
    curl -sSfL --retry 5 -o "$tmp/rustup-init" \
        "https://static.rust-lang.org/rustup/archive/$RUSTUP_VERSION/x86_64-unknown-linux-gnu/rustup-init"
    echo "$RUSTUP_SHA256  $tmp/rustup-init" | sha256sum -c -
    chmod +x "$tmp/rustup-init"
    # Adds ~/.cargo/bin to PATH in ~/.profile and ~/.bashrc.
    "$tmp/rustup-init" -y -q --profile minimal --default-toolchain none
    rm -rf "$tmp"
fi
rustup toolchain install --profile minimal "$RUST_STABLE" \
    --component rust-src,llvm-tools,rustfmt,clippy \
    --target x86_64-unknown-none,x86_64-unknown-uefi,x86_64-unknown-linux-musl,aarch64-unknown-none,aarch64-unknown-none-softfloat,aarch64-unknown-linux-musl,riscv64gc-unknown-none-elf,riscv64gc-unknown-linux-musl,i586-unknown-linux-musl
rustup default "$RUST_STABLE"
rustup toolchain install --profile minimal "$RUST_NIGHTLY" \
    --target x86_64-unknown-none,aarch64-unknown-none,aarch64-unknown-none-softfloat,riscv64gc-unknown-none-elf,riscv64gc-unknown-linux-musl
# llvm-strip on PATH from Rust's llvm-tools, as dross-tools/bin does (netstack3, desktop/gpu).
mkdir -p "$HOME/.local/bin"
ln -sf "$(rustc --print sysroot)/lib/rustlib/x86_64-unknown-linux-gnu/bin/llvm-strip" "$HOME/.local/bin/llvm-strip"

# Host C (driver/: gpud's amdgpu display code, cedar) is written for clang, the Mac's cc: cedar passes clang's
# -ferror-limit, and GCC 16 (Debian testing's cc) refuses gpud's int64_t/long long pointer mismatches.
# [env] doesn't override a CC set in the environment.
cat > "$HOME/.cargo/config.toml" <<'EOF'
# Written by dross's .webb3/setup.sh: host C builds use clang, as on the Mac.
[env]
CC_x86_64_unknown_linux_gnu = "clang"
CXX_x86_64_unknown_linux_gnu = "clang++"
EOF

step "Zig $ZIG_VERSION"
zig_dir=/opt/zig-$ZIG_VERSION
if [ ! -x "$zig_dir/zig" ]; then
    tmp=$(mktemp -d)
    curl -sSfL --retry 5 -o "$tmp/zig.tar.xz" "https://ziglang.org/download/$ZIG_VERSION/zig-x86_64-linux-$ZIG_VERSION.tar.xz"
    echo "$ZIG_SHA256  $tmp/zig.tar.xz" | sha256sum -c -
    tar -xJf "$tmp/zig.tar.xz" -C "$tmp"
    sudo rm -rf "$zig_dir"
    sudo mv "$tmp/zig-x86_64-linux-$ZIG_VERSION" "$zig_dir"
    rm -rf "$tmp"
fi
sudo ln -sf "$zig_dir/zig" /usr/local/bin/zig

step "versions"
rustc --version; rustc "+$RUST_NIGHTLY" --version; zig version; glslc --version | head -1
qemu-system-x86_64 --version | head -1; qemu-system-aarch64 --version | head -1; clang --version | head -1
dpkg-query -W -f '${Package} ${Version}\n' "${packages[@]}"

step "cargo fetch (dross, desktop, driver)"
(cd "$repo/dross" && cargo fetch --locked)
(cd "$repo/dross" && cargo fetch --locked --manifest-path desktop/Cargo.toml)
(cd "$repo/driver" && cargo fetch --locked)

step "host tests' builds"
(cd "$repo/dross" && cargo test --locked -p acpi-tables -p pmm --no-run)
(cd "$repo/driver" && cargo test --locked --no-run)

step "x86 QEMU image (warms dross/target and the Alpine download)"
out=$(mktemp -d)
(cd "$repo/dross" && cargo xtask image qemu --out "$out/qemu" >/dev/null)
rm -rf "$out"

step "done"
df -h / | tail -1
du -sh "$HOME/.rustup" "$HOME/.cargo" "$repo/dross/target" "$repo/dross/desktop/target" "$repo/driver/target" 2>/dev/null || true
