#!/bin/sh
# Keeps tailscaled running. It stays logged out until the machine is enrolled, once, with a one-off key:
#   /oscar/bin/tailscale --socket=/run/tailscale/tailscaled.sock up --auth-key=file:KEYFILE --hostname=NAME
# The node's keys are then in /var/lib/tailscale, and no auth key is needed again.
# tailscaled drives a TUN link, tailscale0, in netd (netstack3/netd/LINKS.md): every program reaches tailnet addresses
# directly, and netd sends tailnet names to MagicDNS. Should tailscaled with the TUN link stop within 30 s, as on a
# system without one, it runs on its own stack from then on, reachable only through its SOCKS5 proxy at
# 127.0.0.1:1055. Tailnet peers reach this machine's listeners either way.
# /etc/tailscale.env, if there is one, has settings for a test's private control server.
[ -f /etc/tailscale.env ] && . /etc/tailscale.env
mkdir -p /run/tailscale /var/lib/tailscale
chmod 700 /var/lib/tailscale
tun=tailscale0
proxy=
while :; do
    started=$(cut -d. -f1 /proc/uptime)
    /oscar/bin/tailscaled --tun=$tun --statedir=/var/lib/tailscale --socket=/run/tailscale/tailscaled.sock \
        --port=41641 --no-logs-no-support $proxy &
    echo $! > /run/tailscale/tailscaled.pid
    wait $!
    status=$?
    if [ "$tun" != userspace-networking ] && [ $(( $(cut -d. -f1 /proc/uptime) - started )) -lt 30 ]; then
        echo "tailscaled with the TUN link exited with status $status at once; running it on its own stack"
        tun=userspace-networking
        proxy=--socks5-server=127.0.0.1:1055
    fi
    echo "tailscaled exited with status $status; starting it again in 5 s"
    sleep 5
done
