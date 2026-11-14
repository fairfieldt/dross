#!/bin/sh
# booted-ok.sh: exits 0 once the desktop is up: the launcher running (initctl) and SSH listening (Dropbear exits when it
# can't listen, so one still running 2 s later is listening). init's `send` after it tells boot-update the boot is OK,
# so a trial image is confirmed (desktop/oscar/platforms/hallow.toml). At most about 30 s.
i=0
while [ $i -lt 20 ]; do
    if /usr/bin/initctl list 2>/dev/null | grep -q 'running.*oscar-launcher' && pidof dropbear >/dev/null; then
        sleep 2
        if pidof dropbear >/dev/null; then
            echo "booted-ok: the launcher is running and SSH is listening"
            exit 0
        fi
    fi
    i=$((i + 1))
    sleep 1
done
echo "booted-ok: the launcher or SSH did not come up"
exit 1
