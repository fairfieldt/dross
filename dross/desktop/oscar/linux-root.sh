#!/bin/sh
# linux-root.sh ROOT [DATA FILES]: links what the Linux root at ROOT has into / wherever the boot root has nothing at
# that path. ROOT is on the data disk (desktop_graph.LINUX_ROOT_DIR, put there by tools/ship.py --missing). The boot
# root's own files (BusyBox, Dropbear, the image's keys) always win, and a missing or partial root changes nothing
# else. Safe to run again: anything already at a path, a link made before included, is left alone. Then the apps'
# data the root has (DATA) goes into the user's files (FILES), as user-data.sh copies it.
root=$1
[ -d "$root/usr" ] || { echo "linux-root: no root at $root"; exit 0; }
made=0
set -- "$2" "$3" ""
data=$1 files=$2
shift 2
while [ $# -gt 0 ]; do
    dir=$1
    shift
    for entry in "$root$dir"/* "$root$dir"/.[!.]*; do
        [ -e "$entry" ] || [ -L "$entry" ] || continue
        path=${entry#"$root"}
        case "$path" in /disk|/dev|/proc|/sys|/run|/tmp) continue ;; esac
        if [ -L "$path" ]; then
            continue
        elif [ -d "$path" ]; then
            if [ -d "$entry" ] && [ ! -L "$entry" ]; then set -- "$@" "$path"; fi
        elif [ ! -e "$path" ]; then
            ln -s "$entry" "$path" && made=$((made + 1))
        fi
    done
done
echo "linux-root: $made links into $root"
if [ -n "$data" ] && [ -f /etc/user-data.sh ]; then
    sh /etc/user-data.sh "$data" "$files"
fi
