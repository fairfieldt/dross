#!/bin/sh
# The host tests that run anywhere (README.md, driver/README.md): dross's allocator and ACPI tests, the driver
# workspace's tests, and the kernel and pcid safety checks that compile production sources by path (each its own
# workspace, found by directory so a new one is covered; they rot silently unless something builds them). webb3's
# [checks] run names this.
set -eu
cd "$(dirname "$0")/.."
(cd dross && cargo test --locked -p acpi-tables -p pmm)
(cd driver && cargo test --locked)
for tool in dross/kernel/tools/*/ dross/user/pcid/tools/*/; do
    [ -f "$tool/Cargo.toml" ] || continue
    (cd "$tool" && cargo test --locked)
done
