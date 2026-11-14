#!/bin/sh
# sshd-loop.sh HOSTKEY: SSH on port 22 whenever the network can take it. Dropbear exits when it can't listen (no
# network yet, or a cable plugged in later), so it is started again every 10 s; only the first try's errors are logged.
quiet=
while :; do
    if [ -z "$quiet" ]; then
        /usr/sbin/dropbear -F -s -p 22 -r "$1"
    else
        /usr/sbin/dropbear -F -s -p 22 -r "$1" 2>/dev/null
    fi
    quiet=1
    sleep 10
done
