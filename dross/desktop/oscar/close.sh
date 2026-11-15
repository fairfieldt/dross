#!/bin/sh
# close [-f] APP: closes a desktop app running in the user's session, from a shell or over SSH, as its windows' close
# buttons do: it can save first. One that hasn't gone after 10 s is ended. With -f it is ended at once, with all it
# started, for an app that won't close. APP is its name in the launcher's list. Exits 0 once it has closed. The
# launcher answers through /dev/close/APP, or /dev/close/APP/force.
force=
if [ "$1" = -f ]; then
    force=/force
    shift
fi
if [ $# -ne 1 ] || [ -z "$1" ]; then
    echo "usage: close [-f] APP" >&2
    exit 2
fi
why=$( { : < "/dev/close/$1$force"; } 2>&1 ) && exit 0
case "$why" in
    *[Nn]"o such file"*) echo "close: $1 is not running" >&2 ;;
    *[Nn]"o such device"*) echo "close: there is no desktop session" >&2 ;;
    *[Tt]"imed out"*) echo "close: the launcher didn't say within 60 s whether $1 closed" >&2 ;;
    *[Ii]"nvalid argument"*) echo "close: the launcher can't end $1 at once" >&2 ;;
    *) echo "close: $1 didn't close ($why)" >&2 ;;
esac
exit 1
