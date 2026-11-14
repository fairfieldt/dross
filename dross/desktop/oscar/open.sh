#!/bin/sh
# open APP: starts a desktop app from a shell or over SSH, in the user's session, as choosing it in the launcher does.
# APP is its name in the launcher's list (quake, notepad, terminal...). It waits until the app has started, or for the
# launcher to say why not, and exits 0 only if it started. The launcher answers through /dev/open/APP.
if [ $# -ne 1 ] || [ -z "$1" ]; then
    echo "usage: open APP" >&2
    exit 2
fi
why=$( { : < "/dev/open/$1"; } 2>&1 ) && exit 0
case "$why" in
    *[Nn]"o such file"*) echo "open: $1 is not in the launcher's list" >&2 ;;
    *[Nn]"o such device"*) echo "open: there is no desktop session to open $1 in" >&2 ;;
    *[Tt]"imed out"*) echo "open: the launcher didn't say within 60 s whether $1 started" >&2 ;;
    *) echo "open: $1 didn't start ($why)" >&2 ;;
esac
exit 1
