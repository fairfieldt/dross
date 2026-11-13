#!/bin/sh
# open APP: starts a desktop app from a shell or over SSH, in the user's session, as choosing it in the launcher does.
# APP is its name in the launcher's list (quake, notepad, terminal...). The launcher answers through /dev/open/APP.
if [ $# -ne 1 ] || [ -z "$1" ]; then
    echo "usage: open APP" >&2
    exit 2
fi
if : 2>/dev/null < "/dev/open/$1"; then
    exit 0
fi
echo "open: $1 is not in the launcher's list, or there is no desktop session to open it in" >&2
exit 1
