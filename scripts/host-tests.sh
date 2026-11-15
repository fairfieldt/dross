#!/bin/sh
# The host tests that run anywhere (README.md, driver/README.md): dross's allocator and ACPI tests and the
# driver workspace's tests. webb3's [checks] run names this.
set -eu
cd "$(dirname "$0")/.."
(cd dross && cargo test --locked -p acpi-tables -p pmm)
(cd driver && cargo test --locked)
