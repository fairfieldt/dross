#!/bin/sh
# close APP: closes a desktop app running in the user's session, from a shell or over SSH, as its windows' close
# buttons do: it can save first. One that hasn't gone after 10 s is ended. APP is its name in the launcher's list.
# Exits 0 once it has closed. The launcher answers through /dev/close/APP.
if [ $# -ne 1 ] || [ -z "$1" ]; then
    echo "usage: close APP" >&2
    exit 2
fi
why=$( { : < "/dev/close/$1"; } 2>&1 ) && exit 0
case "$why" in
    *[Nn]"o such file"*) echo "close: $1 is not running" >&2 ;;
    *[Nn]"o such device"*) echo "close: there is no desktop session" >&2 ;;
    *[Tt]"imed out"*) echo "close: the launcher didn't say within 60 s whether $1 closed" >&2 ;;
    *) echo "close: $1 didn't close ($why)" >&2 ;;
esac
exit 1
