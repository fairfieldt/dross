#!/bin/sh
# Do not alter the rustup installation. Only this build's rustc loads our LLVM.
set -eu
base=$(cd -- "$(dirname -- "$0")/../.." && pwd)
export DYLD_LIBRARY_PATH="$base/target/q800-llvm/build-e7dd336e0f78/lib"
exec "$@"
