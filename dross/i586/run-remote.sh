#!/bin/sh
# Boots a build (i586/build.sh) on an x86_64 Linux machine with KVM, from a machine that has none: copies the bundle,
# the kernel built with it and run-qemu.sh to DIR on HOST, runs it there and brings the kernel's log back.
#   run-remote.sh HOST DIR BUNDLE LOG [extra QEMU arguments]
# BUNDLE is target/i586/BUNDLE.bundle, with target/i586/BUNDLE.kernel; LOG is where the log lands here. DIR is a directory of the caller's own on HOST
# (it is made if missing, and nothing in it but these files is touched). FILES names more files to copy there first
# (a disk image), which extra arguments can then name relative to DIR. TIMEOUT, CPU, MEM and ACCEL reach run-qemu.sh.
# RUNNER is a Python script and its arguments, copied there too and run in run-qemu.sh's place with run-qemu.sh's
# command line after its own arguments, to drive QEMU from beside it (user/usbd/tests/ohci-qemu.py).
# Exits as run-qemu.sh does: 0 when the run reported success.
set -eu
[ $# -ge 4 ] || { echo 'usage: run-remote.sh HOST DIR BUNDLE LOG [extra QEMU arguments]' >&2; exit 2; }
host=$1
dir=$2
bundle=$3
log=$4
shift 4
here=$(cd "$(dirname "$0")/.." && pwd)
quote() {
    printf "'%s' " "$(printf %s "$1" | sed "s/'/'\\\\''/g")"
}
arguments=
for argument in "$@"; do
    arguments="$arguments$(quote "$argument")"
done
environment=
for name in TIMEOUT CPU MEM ACCEL; do
    eval "value=\${$name-}"
    [ -z "$value" ] || environment="$environment$name=$(quote "$value")"
done
ssh -o BatchMode=yes "$host" "mkdir -p $(quote "$dir")"
runner=
runner_file=
if [ -n "${RUNNER-}" ]; then
    runner_file=${RUNNER%% *}
    runner="python3 -I ./$(basename "$runner_file")"
    for argument in ${RUNNER#"$runner_file"}; do
        runner="$runner $(quote "$argument")"
    done
    runner_file="$here/$runner_file"
fi
# shellcheck disable=SC2086
scp -q "$here/target/i586/$bundle.kernel" "$here/target/i586/$bundle.bundle" "$here/i586/run-qemu.sh" $runner_file ${FILES-} "$host:$dir/"
status=0
ssh -o BatchMode=yes "$host" "cd $(quote "$dir") && env $environment $runner ./run-qemu.sh $(quote "$bundle.kernel") $(quote "$bundle.bundle") $(quote "$bundle.serial.log") $arguments" || status=$?
scp -q "$host:$dir/$bundle.serial.log" "$log"
exit "$status"
