#!/bin/sh
# Runs COMMAND in /src/dross with TREE mounted at /src and Zig at /opt/zig, as they are in a guest, in a private mount
# namespace, without privileges. A build must see the guest's paths to come out the same: Cargo hashes the absolute path of a
# path dependency outside its workspace into symbol names, which no --remap-path-prefix reaches.
#   linux/selfhost/at-src.sh TREE COMMAND [ARG...]      TREE holds dross/, driver/ and vendor/
set -eu
tree=$(cd "$1" && pwd)
shift
zig=$(dirname "$(readlink -f "$(command -v zig)")")
exec unshare -Urm sh -eu -c '
    tree=$1 zig=$2
    shift 2
    new=$(mktemp -d)
    mount -t tmpfs none "$new"
    for entry in /*; do
        name=${entry#/}
        case $name in
        src|opt) ;;
        *)
            if [ -L "$entry" ]; then
                cp -P "$entry" "$new/$name"
            elif [ -d "$entry" ]; then
                mkdir "$new/$name"
                mount --rbind "$entry" "$new/$name"
            fi
            ;;
        esac
    done
    mkdir -p "$new/src" "$new/opt/zig"
    mount --bind "$tree" "$new/src"
    mount --bind "$zig" "$new/opt/zig"
    PATH=/opt/zig:$PATH exec chroot "$new" sh -c "cd /src/dross && exec \"\$@\"" sh "$@"
' sh "$tree" "$zig" "$@"
