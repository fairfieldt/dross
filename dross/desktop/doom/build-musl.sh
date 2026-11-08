#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
# DROSS_LINUX_ARCH selects the architecture, as unix/cc does.
arch=${DROSS_LINUX_ARCH:-x86_64}
case "$arch" in
    riscv64) rust_target=riscv64gc-unknown-linux-musl; static=' -C target-feature=+crt-static' ;;
    aarch64) rust_target=aarch64-unknown-linux-musl; static=' -C target-feature=+crt-static' ;;
    *) rust_target=$arch-unknown-linux-musl; static= ;;
esac
tools=target/doom-tools/$arch
mkdir -p "$tools"
cat > "$tools/cc" <<CC
#!/bin/sh
for arg in "\$@"; do
    shift
    case "\$arg" in --target=*) ;; *) set -- "\$@" "\$arg" ;; esac
done
exec zig cc -target $arch-linux-musl "\$@"
CC
cat > "$tools/ar" <<'AR'
#!/bin/sh
exec zig ar "$@"
AR
chmod +x "$tools/cc" "$tools/ar"
name=$(printf %s "$rust_target" | tr - _)
key=$(printf %s "$name" | tr a-z A-Z)
export "CC_$name=$PWD/$tools/cc"
export "AR_$name=$PWD/$tools/ar"
export "CARGO_TARGET_${key}_LINKER=rust-lld"
export "CARGO_TARGET_${key}_RUSTFLAGS=-C link-self-contained=yes$static"
cargo build --release --target "$rust_target" -p oscar-doom --bins ${DOOM_FEATURES:+--features "$DOOM_FEATURES"}
python3 - <<'PY'
from pathlib import Path
import hashlib,urllib.request,zipfile
out=Path('target/freedoom');out.mkdir(exist_ok=True)
archive=out/'freedoom-0.13.0.zip'
expected='3f9b264f3e3ce503b4fb7f6bdcb1f419d93c7b546f4df3e874dd878db9688f59'
if not archive.exists():
    with urllib.request.urlopen('https://github.com/freedoom/freedoom/releases/download/v0.13.0/freedoom-0.13.0.zip') as response:
        archive.write_bytes(response.read())
if hashlib.sha256(archive.read_bytes()).hexdigest()!=expected:raise SystemExit('Freedoom archive checksum mismatch')
with zipfile.ZipFile(archive) as z:
    for name in ['freedoom1.wad','COPYING.txt','CREDITS.txt','CREDITS-MUSIC.txt']:
        (out/name).write_bytes(z.read('freedoom-0.13.0/'+name))
PY
