# Ordinary tools on a root on disk, as root. First boot: `tools.sh write`. Second: `tools.sh verify`.
set -e
say() { echo "tools: $*"; }
check() { if eval "$1"; then say "ok   $1"; else say "FAIL $1"; failed=1; fi; }
failed=0
if [ "$1" = write ]; then
    check '[ "$(cat /etc/os-release | head -1)" = NAME=Oscar ]'
    # Where the root is, how full, and what is mounted.
    df / > /tmp/df; cat /tmp/df
    check '[ "$(tail -1 /tmp/df | tr -s " " | cut -d" " -f6)" = / ]'
    check '[ "$(tail -1 /tmp/df | tr -s " " | cut -d" " -f2)" -gt 100000 ]'
    df /tmp | tail -1
    mount > /tmp/mounts; cat /tmp/mounts
    check 'grep -q " on / type ext4 (rw)" /tmp/mounts'
    # /tmp is on the disk, with no limit of its own and shared mappings.
    check '! grep -q " /tmp " /proc/mounts'
    check '[ "$(stat -c %a /tmp)" = 1777 ]'
    dd if=/dev/zero of=/tmp/big bs=1M count=16 2>/dev/null
    check '[ "$(wc -c < /tmp/big)" = 16777216 ]'
    rm /tmp/big
    check '/test/maptest /tmp'
    # The kernel's directories are the kernel's.
    check '[ -c /dev/null ] || [ -e /dev/null ]'
    echo from-tmp > /tmp/x; check '[ "$(cat /tmp/x)" = from-tmp ]'
    check 'mv /tmp/x /root/moved-from-tmp'
    check '[ "$(cat /root/moved-from-tmp)" = from-tmp ] && [ ! -e /tmp/x ]'
    mkdir -p /tmp/d/e; echo leftover > /tmp/d/e/f; echo leftover > /tmp/leftover
    # Files anywhere you would expect.
    mkdir -p /root/a/b/c /var/log /home/user/docs /usr/local/bin
    check '[ -d /root/a/b/c ]'
    echo one > /root/a/one; echo two > /root/a/b/two; echo three > /root/a/b/c/three
    echo line >> /var/log/messages; echo line2 >> /var/log/messages
    check '[ "$(wc -l < /var/log/messages)" = 2 ]'
    echo hosted > /etc/hostname
    # mv, a file and a directory, across directories and over a file.
    mv /root/a/one /root/a/uno; check '[ "$(cat /root/a/uno)" = one ] && [ ! -e /root/a/one ]'
    mv /root/a/b/c /root/a/cc; check '[ "$(cat /root/a/cc/three)" = three ] && [ ! -e /root/a/b/c ]'
    echo old > /root/a/replaced; echo new > /root/a/replacer; mv /root/a/replacer /root/a/replaced
    check '[ "$(cat /root/a/replaced)" = new ] && [ ! -e /root/a/replacer ]'
    # chmod, and what it does.
    echo secret > /root/secret; chmod 600 /root/secret
    check '[ "$(stat -c %a /root/secret)" = 600 ]'
    printf '#!/bin/sh\necho ran-from-disk\n' > /usr/local/bin/hello; chmod 755 /usr/local/bin/hello
    check '[ "$(/usr/local/bin/hello)" = ran-from-disk ]'
    chmod 644 /usr/local/bin/hello
    check '! /usr/local/bin/hello 2>/dev/null'
    chmod 755 /usr/local/bin/hello
    # ln, hard and symbolic.
    echo linked > /root/original; ln /root/original /root/hard; ln -s original /root/soft
    check '[ "$(stat -c %h /root/original)" = 2 ] && [ "$(cat /root/hard)" = linked ] && [ "$(cat /root/soft)" = linked ]'
    check '[ "$(readlink /root/soft)" = original ]'
    # tar, out and back, with a big enough file.
    head -c 3000000 /dev/urandom > /root/a/random
    sum=$(sha256sum /root/a/random | cut -c1-64); echo "$sum" > /root/random.sum
    tar -cf /root/archive.tar -C /root a
    mkdir /root/unpacked; tar -xf /root/archive.tar -C /root/unpacked
    check '[ "$(sha256sum /root/unpacked/a/random | cut -c1-64)" = "$sum" ]'
    check '[ "$(cat /root/unpacked/a/cc/three)" = three ]'
    # rm -r, of a tree of many files and of an open one.
    i=0; mkdir /root/tree; while [ $i -lt 400 ]; do mkdir -p /root/tree/d$((i % 20)); echo $i > /root/tree/d$((i % 20))/f$i; i=$((i + 1)); done
    check '[ "$(ls /root/tree/d3 | wc -l)" = 20 ]'
    rm -r /root/tree; check '[ ! -e /root/tree ]'
    rm -r /root/unpacked; check '[ ! -e /root/unpacked ]'
    # vi, on a terminal: new text, write, quit; then open it again and add a line.
    check '/test/ptykeys "iwritten by vi\\e:wq\\n" /bin/vi /root/edited'
    check '[ "$(cat /root/edited)" = "written by vi" ]'
    check '/test/ptykeys "Goappended\\e:wq\\n" /bin/vi /root/edited'
    check '[ "$(tail -1 /root/edited)" = appended ]'
    # A dynamically linked program, its linker and library all from this disk.
    check '/usr/bin/dyntest'
    # Directories have a size, and the root its free space from statfs.
    check '[ "$(stat -c %s /root)" -ge 4096 ]'
    # /proc: what free, ps and top read.
    free > /tmp/free; cat /tmp/free
    check '[ "$(grep -c "^Mem:" /tmp/free)" = 1 ] && [ "$(sed -n 2p /tmp/free | tr -s " " | cut -d" " -f2)" -gt 100000 ]'
    sleep 30 & sleeper=$!
    ps > /tmp/ps; cat /tmp/ps
    check 'grep -q "fsd" /tmp/ps && grep -q "usbd" /tmp/ps'
    check 'grep -q "^ *$sleeper .*sleep 30" /tmp/ps'
    check 'grep -q "^ *$$ " /tmp/ps'
    check '[ "$(tr "\\0" " " < /proc/$sleeper/cmdline)" = "sleep 30 " ]'
    check '[ "$(cat /proc/$sleeper/comm)" = sleep ]'
    check 'grep -q "^State:.S" /proc/$sleeper/status'
    check '[ "$(cut -d" " -f4 /proc/$sleeper/stat)" = "$$" ]'
    check '[ "$(readlink /proc/self/exe)" = /bin/busybox ]'
    check '[ "$(readlink /proc/$$/cwd)" = "$(pwd)" ]'
    check 'ls /proc | grep -q "^$sleeper$"'
    check 'ls /proc/$sleeper | grep -q "^cmdline$"'
    kill $sleeper; wait $sleeper 2>/dev/null || true
    check '[ ! -e /proc/$sleeper ]'
    # A pid is gone as soon as wait returns it, however quickly that was.
    gone=0
    for i in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20 21 22 23 24 25 26 27 28 29 30 31 32; do
        sleep 30 & short=$!
        kill $short; wait $short 2>/dev/null || true
        [ -e /proc/$short ] || gone=$((gone + 1))
    done
    check '[ $gone = 32 ]'
    check '[ ! -e /proc/nonesuch ]'
    check 'head -1 /proc/meminfo | grep -q "^MemTotal: *[1-9]"'
    check 'grep -q "^cpu " /proc/stat && grep -q "^btime " /proc/stat'
    check '[ "$(cut -d. -f1 /proc/uptime)" -lt 3600 ]'
    check '! touch /proc/newfile 2>/dev/null'
    check 'uptime | grep -q load'
    check 'top -b -n 1 > /tmp/top && grep -q "^Mem:" /tmp/top && grep -q "fsd" /tmp/top && grep -q "CPU" /tmp/top'
    head -14 /tmp/top
    # Times come from a real clock now.
    now=$(date +%s); then=$(stat -c %Y /root/secret)
    check '[ $((now - then)) -lt 600 ] && [ $then -gt 1700000000 ]'
    date; ls -l /root | head -5
    sync
else
    check '[ "$(cat /etc/hostname)" = hosted ]'
    check '[ "$(wc -l < /var/log/messages)" = 2 ]'
    check '[ "$(cat /root/moved-from-tmp)" = from-tmp ]'
    check '[ -z "$(ls -A /tmp)" ]'
    check '[ "$(stat -c %a /tmp)" = 1777 ]'
    check '[ "$(cat /root/a/uno)" = one ] && [ "$(cat /root/a/cc/three)" = three ] && [ "$(cat /root/a/replaced)" = new ]'
    check '[ "$(stat -c %a /root/secret)" = 600 ]'
    check '[ "$(/usr/local/bin/hello)" = ran-from-disk ]'
    check '[ "$(stat -c %h /root/original)" = 2 ] && [ "$(readlink /root/soft)" = original ] && [ "$(cat /root/hard)" = linked ]'
    check '[ "$(sha256sum /root/a/random | cut -c1-64)" = "$(cat /root/random.sum)" ]'
    check '[ ! -e /root/tree ] && [ ! -e /root/unpacked ]'
    check '[ "$(head -1 /root/edited)" = "written by vi" ] && [ "$(tail -1 /root/edited)" = appended ]'
    # The RAM tree starts empty each boot.
    check '[ ! -e /tmp/df ]'
    ls -l /root | head -4
    # Leave it all as it was, then sync.
    rm -r /root/a /root/archive.tar /var/log/messages
    sync
fi
[ "$failed" = 0 ] && say passed
[ "$failed" = 0 ] || exit 1
# Ending the boot unmounts the disk: `reboot` here, `reboot -f` after the second boot, each checked from outside.
if [ "$1" = write ]; then reboot; else reboot -f; fi
sleep 30
exit 1
