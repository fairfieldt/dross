#!/bin/sh
# ssh-keys.sh RAM KEPT: makes the machine's own SSH host key the one Dropbear uses. Dropbear makes a key in RAM
# (/etc/dropbear leads there) on its first connection, so SSH works with no disk at all; this, once the disk is there,
# puts the key kept in KEPT (on a system or data disk) in its place, or keeps the one made in RAM there the first time,
# or makes one. A machine without a writable disk keeps a key per boot.
key=dropbear_ed25519_host_key
mkdir -p "$1" "$2" 2>/dev/null
if [ -s "$2/$key" ]; then
    cp "$2/$key" "$1/$key.new" && mv "$1/$key.new" "$1/$key"
elif [ -s "$1/$key" ]; then
    cp "$1/$key" "$2/$key.new" && mv "$2/$key.new" "$2/$key"
else
    /usr/sbin/dropbearkey -t ed25519 -f "$2/$key.new" >/dev/null 2>&1 && mv "$2/$key.new" "$2/$key" &&
        cp "$2/$key" "$1/$key"
    rm -f "$2/$key.new.pub"
fi
chmod 600 "$1/$key" "$2/$key" 2>/dev/null
sync
[ -s "$2/$key" ] && echo "ssh-keys: the host key is kept in $2" || echo "ssh-keys: no disk to keep the host key on; it lasts this boot"
