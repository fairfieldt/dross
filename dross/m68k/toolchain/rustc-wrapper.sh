#!/bin/sh
# Do not alter the rustup installation. Only this build's rustc loads our LLVM.
set -eu
base=$(cd -- "$(dirname -- "$0")/../.." && pwd)
if [ -z "${DROSS_M68K_LLVM:-}" ]; then
    version=$(python3 "$base/m68k/toolchain/llvm.py" --version)
    DROSS_M68K_LLVM="$base/target/q800-llvm/build-$version/lib"
fi
test -f "$DROSS_M68K_LLVM/libLLVM.dylib"
export DYLD_LIBRARY_PATH="$DROSS_M68K_LLVM"
exec "$@"
