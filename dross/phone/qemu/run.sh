#!/bin/sh
# Usage: run.sh LOAD_JSON [QEMU ARGS...]
# Boots sdm845-lite from LOAD_JSON under HVF, console on stdio. SDM845_TIMEOUT
# bounds the run, in seconds (default 300), so nothing is left running.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
load=$1
shift
exec timeout "${SDM845_TIMEOUT:-300}" "$here/../../target/qemu/build/qemu-system-aarch64" \
    -accel hvf -M "sdm845-lite,load=$load" -nodefaults -display none -serial stdio "$@"
