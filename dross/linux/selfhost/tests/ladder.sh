#!/bin/sh
# Climbs from "rustc starts" to building the kernel, one step at a time; fails at the first that fails.
#   ladder.sh [kernel]      with kernel, only that step
export PATH=/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin HOME=/work TMPDIR=/work/tmp CARGO_HOME=/work/cargo CARGO_TERM_COLOR=never
step() {
    name=$1
    shift
    start=$(date +%s)
    echo "LADDER $name: start"
    "$@" || { echo "LADDER $name: failed with $? after $(($(date +%s) - start)) s"; exit 1; }
    echo "LADDER $name: ok in $(($(date +%s) - start)) s"
}
if [ "${1:-}" != kernel ]; then
    step rustc rustc -vV
    step cargo cargo -V
    step cc cc --version
    cd /work
    step hello-compile rustc -Copt-level=0 hello.rs -o hello
    step hello-run ./hello
    step hello-opt rustc -Copt-level=3 -Ccodegen-units=4 hello.rs -o hello-opt
    step hello-opt-run ./hello-opt
    cd /work/nodeps
    step cargo-nodeps cargo build --offline
    step cargo-nodeps-run target/debug/nodeps
    cd /work/pm
    step cargo-procmacro cargo build --offline
    step cargo-procmacro-run target/debug/pmuser
fi
cd /src/dross
step kernel cargo build --offline --release -p dross --target x86_64-unknown-none --config 'target.x86_64-unknown-none.rustflags=["--remap-path-prefix=/src=/s"]'
sha256sum target/x86_64-unknown-none/release/dross
sync
