#!/bin/sh
# The host tests that run anywhere (README.md, driver/README.md): dross's allocator and ACPI tests, the driver
# workspace's tests, and the kernel and pcid safety checks that compile production sources by path (each its own
# workspace; they rot silently unless something builds them). webb3's [checks] run names this.
set -eu
cd "$(dirname "$0")/.."
(cd dross && cargo test --locked -p acpi-tables -p pmm)
(cd driver && cargo test --locked)
for tool in \
    dross/kernel/tools/pcie-retained-check \
    dross/kernel/tools/sio-deny-check \
    dross/kernel/tools/sio-empty-check \
    dross/user/pcid/tools/apple-capsule \
    dross/user/pcid/tools/apple-dart-check \
    dross/user/pcid/tools/apple-link-check
do
    (cd "$tool" && cargo test --locked)
done
