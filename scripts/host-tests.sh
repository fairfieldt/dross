#!/bin/sh
# The host tests that run anywhere (README.md, driver/README.md): dross's allocator, ACPI and unixd tests, the driver
# workspace's tests, and the kernel and pcid safety checks that compile production sources by path (each its own
# workspace, found by directory so a new one is covered; they rot silently unless something builds them).
# webb3's [checks] run names this; .webb3/setup.sh provides the toolchains (glslc and clang for driver/).
# Every step runs even if an earlier one fails; the script lists the failed steps at the end and exits 1.
set -u
cd "$(dirname "$0")/.."
failed=""
step() {
    name=$1
    shift
    echo "== $name"
    if ! "$@"; then
        echo "== FAILED: $name"
        failed="$failed
  $name"
    fi
}
# Runs a command in a directory, in a subshell.
in_dir() {
    (cd "$1" && shift && "$@")
}
step "dross: acpi-tables, pmm" in_dir dross cargo test --locked -p acpi-tables -p pmm
step "dross: unixd (its Linux structures against dross/linux/i386-layout.c)" in_dir dross cargo test --locked -p dross-unixd --no-default-features
step "dross: every block server keeps the restart handshake" python3 -B dross/user/rt/tools/test_block_servers.py
step "driver workspace" in_dir driver cargo test --locked
for tool in dross/kernel/tools/*/ dross/user/pcid/tools/*/; do
    [ -f "$tool/Cargo.toml" ] || continue
    step "$tool" in_dir "$tool" cargo test --locked
done
# memory-retirement-check: its path tests, and the custody model it generates from the actual kernel sources
# (README.md there). Its QEMU check (check-cpu.py) needs HVF and is not a host test.
retirement=dross/kernel/tools/memory-retirement-check
model=target/host-tests/memory-retirement
step "$retirement: check-cpu paths" python3 -B "$retirement/test-check-cpu.py"
retirement_model() {
    rm -rf "$model/source" &&
        python3 -B "$retirement/generate-host.py" --out "$model/source" &&
        cargo test --manifest-path "$model/source/Cargo.toml" --target-dir "$model/cargo" -- --test-threads=1
}
step "$retirement: custody model" retirement_model
if [ -n "$failed" ]; then
    echo "== host tests FAILED:$failed"
    exit 1
fi
echo "== host tests passed"
