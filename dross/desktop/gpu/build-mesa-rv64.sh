#!/bin/sh
# Cross-builds unmodified libdrm and Mesa (r600 and softpipe, without LLVM) for
# riscv64-linux-musl or aarch64-linux-musl. Output: DEST/usr/lib plus DEST/SOURCES (sources and hashes).
# Needs zig, ninja, python3 with venv, flex, bison >= 3 and llvm-strip.
# Usage: build-mesa-rv64.sh DEST
set -eu
dest=$(mkdir -p "$1" && cd "$1" && pwd)
here=$(cd "$(dirname "$0")" && pwd)
arch=${DROSS_LINUX_ARCH:-riscv64}
case "$arch" in
    riscv64) cpu_flag=-mcpu=baseline_rv64 ;;
    aarch64) cpu_flag= ;;
    *) echo "unsupported Mesa architecture: $arch" >&2; exit 2 ;;
esac
work=$here/target/mesa-$arch
mesa=mesa-25.1.9
mesa_sha=412df33a1bb3c785ed698555a3972118a37c458e7accf6ae53f4bb87b3db454a
drm=libdrm-2.4.125
drm_sha=d4bae92797a50f81a93524762e0410a49cd84cfa0f997795bc0172ac8fb1d96a
mkdir -p "$work/tools" "$work/src"
cd "$work"
fetch() { # url sha
    file=src/${1##*/}
    [ -f "$file" ] || curl -fsSL -o "$file" "$1"
    got=$(shasum -a 256 "$file" | cut -d' ' -f1)
    [ "$got" = "$2" ] || { echo "$file: sha256 $got, expected $2" >&2; exit 1; }
}
fetch "https://archive.mesa3d.org/$mesa.tar.xz" "$mesa_sha"
fetch "https://dri.freedesktop.org/libdrm/$drm.tar.xz" "$drm_sha"
[ -d "src/$mesa" ] || tar -xf "src/$mesa.tar.xz" -C src
[ -d "src/$drm" ] || tar -xf "src/$drm.tar.xz" -C src
[ -x venv/bin/meson ] || { python3 -m venv venv; venv/bin/pip -q install 'meson==1.8.5' 'mako==1.3.10' 'pyyaml==6.0.3' 'packaging==25.0'; }
PATH=$work/venv/bin:/opt/homebrew/opt/bison/bin:/opt/homebrew/opt/llvm/bin:$PATH
export PATH
# zig only takes linker scripts in the joined -Wl,--option=path form.
for tool in cc c++; do
    cat > "tools/$tool" <<CC
#!/bin/sh
for a in "\$@"; do
    shift
    case "\${joined:-}" in
        '') ;;
        *) set -- "\$@" "\$joined=\$a"; joined=; continue ;;
    esac
    case "\$a" in
        -Wl,--version-script|-Wl,--dynamic-list) joined=\$a ;;
        *) set -- "\$@" "\$a" ;;
    esac
done
exec zig $tool -target $arch-linux-musl $cpu_flag "\$@"
CC
done
printf '#!/bin/sh\nexec zig ar "$@"\n' > tools/ar
printf '#!/bin/sh\nexec zig ranlib "$@"\n' > tools/ranlib
chmod +x tools/*
cat > cross.ini <<CROSS
[binaries]
c = '$work/tools/cc'
cpp = '$work/tools/c++'
ar = '$work/tools/ar'
ranlib = '$work/tools/ranlib'
strip = 'llvm-strip'
pkg-config = 'pkg-config'
[host_machine]
system = 'linux'
cpu_family = '$arch'
cpu = '$arch'
endian = 'little'
CROSS
PKG_CONFIG_PATH=$work/stage/usr/lib/pkgconfig
PKG_CONFIG_LIBDIR=$work/stage/usr/lib/pkgconfig
PKG_CONFIG_SYSROOT_DIR=$work/stage
export PKG_CONFIG_PATH PKG_CONFIG_LIBDIR PKG_CONFIG_SYSROOT_DIR
[ -f build-drm/build.ninja ] || meson setup build-drm "src/$drm" --cross-file cross.ini --prefix=/usr --libdir=lib \
    --buildtype=release -Dintel=disabled -Dradeon=enabled -Damdgpu=disabled -Dnouveau=disabled -Dvmwgfx=disabled \
    -Domap=disabled -Dexynos=disabled -Dfreedreno=disabled -Dtegra=disabled -Dvc4=disabled -Detnaviv=disabled \
    -Dcairo-tests=disabled -Dman-pages=disabled -Dvalgrind=disabled -Dtests=false -Dudev=false
ninja -j "${CARGO_BUILD_JOBS:-4}" -C build-drm
DESTDIR=$work/stage meson install -C build-drm --no-rebuild
[ -f build-mesa/build.ninja ] || meson setup build-mesa "src/$mesa" --cross-file cross.ini --prefix=/usr --libdir=lib \
    --buildtype=release -Db_ndebug=true -Dllvm=disabled -Dgallium-drivers=r600,softpipe -Dvulkan-drivers= -Dplatforms= \
    -Degl=enabled -Dgbm=enabled -Dglx=disabled -Dopengl=true -Dgles1=disabled -Dgles2=enabled -Dshared-glapi=enabled \
    -Dxmlconfig=disabled -Dzstd=disabled -Dexpat=disabled -Dvalgrind=disabled -Dlibunwind=disabled -Dlmsensors=disabled \
    -Dbuild-tests=false -Dgallium-vdpau=disabled -Dgallium-va=disabled -Dvideo-codecs= -Dtools= -Dshader-cache=disabled
ninja -j "${CARGO_BUILD_JOBS:-4}" -C build-mesa
DESTDIR=$work/stage meson install -C build-mesa --no-rebuild
rm -rf "$dest/usr"
mkdir -p "$dest/usr"
cp -R stage/usr/lib "$dest/usr/lib"
cp -R stage/usr/include "$dest/usr/include"
rm -rf "$dest/usr/lib/pkgconfig"
find "$dest/usr/lib" -type f -name '*.so*' -exec llvm-strip --strip-unneeded {} \;
{
    echo "$mesa $mesa_sha https://archive.mesa3d.org/$mesa.tar.xz"
    echo "$drm $drm_sha https://dri.freedesktop.org/libdrm/$drm.tar.xz"
    grep -E '^(source_url|source_hash)' "src/$mesa/subprojects/zlib.wrap" | sed 's/^/zlib wrap /'
    zig version | sed 's/^/zig /'
} > "$dest/SOURCES"
