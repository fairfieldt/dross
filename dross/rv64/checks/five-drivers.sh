#!/bin/sh
# Five's driver check, for a batch image only (rv64/build-graph.py --check): each driver restarted over init's
# control, then ended as a crash would, with the 600p's files written and read back after each, every step reported
# on the console as `five-check: ...`. gpud goes last: the window server keeps the surface of the run it acquired.
say() { echo "five-check: $*" > /dev/console; }
files() {
    echo "$1" > "/disk/home/five-check-$1"; sync
    if [ "$(cat "/disk/home/five-check-$1")" = "$1" ]; then say "files after $1 ok"; else say "files after $1 FAILED"; fi
}
sleep 30
say start
for name in nvmed usbd rv-net; do
    initctl restart "$name"; say "restart $name exit $?"; sleep 15; files "restart-$name"
done
for name in nvmed usbd rv-net; do
    initctl kill "$name"; say "kill $name exit $?"; sleep 15; files "kill-$name"
done
initctl list > /dev/console 2>&1
initctl restart gpud; say "restart gpud exit $?"; sleep 20; files restart-gpud
say done
