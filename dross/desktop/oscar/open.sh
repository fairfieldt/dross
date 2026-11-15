#!/bin/sh
# open APP [ARGUMENT]: starts a desktop app from a shell or over SSH, in the user's session, as choosing it in the
# launcher does. APP is its name in the launcher's list (quake, notepad, terminal...). ARGUMENT is for an app that
# takes one: the browser's page to start at (`open browser https://example.com/`). It waits until the app has
# started, or for the launcher to say why not, and exits 0 only if it started. The launcher answers through
# /dev/open/APP, or /dev/open/APP/ARGUMENT, the argument as it is, slashes and all.
if [ $# -lt 1 ] || [ $# -gt 2 ] || [ -z "$1" ]; then
    echo "usage: open APP [ARGUMENT]" >&2
    exit 2
fi
path="/dev/open/$1"
[ $# -eq 2 ] && path="$path/$2"
why=$( { : < "$path"; } 2>&1 ) && exit 0
case "$why" in
    *[Nn]"o such file"*) echo "open: $1 is not in the launcher's list" >&2 ;;
    *[Nn]"o such device"*) echo "open: there is no desktop session to open $1 in" >&2 ;;
    *[Tt]"imed out"*) echo "open: the launcher didn't say within 60 s whether $1 started" >&2 ;;
    *[Ii]"nvalid argument"*) echo "open: $1 doesn't take \"$2\"" >&2 ;;
    *[Bb]"usy"*) echo "open: $1 is already open; close it first to open \"$2\"" >&2 ;;
    *) echo "open: $1 didn't start ($why)" >&2 ;;
esac
exit 1
