#!/bin/sh
# Keeps tailscaled running. It stays logged out until the machine is enrolled, once, with a one-off key:
#   /oscar/bin/tailscale --socket=/run/tailscale/tailscaled.sock up --auth-key=file:KEYFILE --hostname=NAME
# The node's keys are then in /var/lib/tailscale, and no auth key is needed again. On a machine with its own system disk
# that is a link to /system/tailscale, so the tailnet doesn't depend on the user's data disk; the disk may come up after
# this starts (a first start formats it), so the script waits for its state folder, up to 2 minutes.
# tailscaled drives a TUN link, tailscale0, in netd (netstack3/netd/LINKS.md): every program reaches tailnet addresses
# directly, and netd sends tailnet names to MagicDNS. Should tailscaled with the TUN link stop within 30 s, as on a
# system without one, it runs on its own stack from then on, reachable only through its SOCKS5 proxy at
# 127.0.0.1:1055. Tailnet peers reach this machine's listeners either way.
# /etc/tailscale.env, if there is one, has settings for a test's private control server.
[ -f /etc/tailscale.env ] && . /etc/tailscale.env
mkdir -p /run/tailscale
# The CLI looks for the daemon at /var/run/tailscale/tailscaled.sock, as on Linux, where /var/run is /run.
[ -e /var/run ] || ln -s /run /var/run
state=$(readlink /var/lib/tailscale || echo /var/lib/tailscale)
waited=0
until mkdir -p "$state" 2>/dev/null; do
    [ $waited -ge 120 ] && { echo "no state folder $state after 120 s; tailscaled not started"; exit 1; }
    sleep 1
    waited=$((waited + 1))
done
chmod 700 "$state"
tun=tailscale0
proxy=
while :; do
    started=$(cut -d. -f1 /proc/uptime)
    /oscar/bin/tailscaled --tun=$tun --statedir=/var/lib/tailscale --socket=/run/tailscale/tailscaled.sock \
        --port=41641 --no-logs-no-support $proxy &
    echo $! > /run/tailscale/tailscaled.pid
    wait $!
    status=$?
    if [ "${TUN_ONLY:-0}" != 1 ] && [ "$tun" != userspace-networking ] && [ $(( $(cut -d. -f1 /proc/uptime) - started )) -lt 30 ]; then
        echo "tailscaled with the TUN link exited with status $status at once; running it on its own stack"
        tun=userspace-networking
        proxy=--socks5-server=127.0.0.1:1055
    fi
    echo "tailscaled exited with status $status; starting it again in 5 s"
    sleep 5
done
