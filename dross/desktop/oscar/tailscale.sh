#!/bin/sh
# Keeps tailscaled running. It stays logged out until the machine is enrolled, once, with a one-off key:
#   /oscar/bin/tailscale --socket=/run/tailscale/tailscaled.sock up --auth-key=file:KEYFILE --hostname=NAME
# The node's keys are then in /var/lib/tailscale, and no auth key is needed again.
# Programs reach the tailnet through its SOCKS5 proxy at 127.0.0.1:1055. Tailnet peers reach this machine's listeners.
# /etc/tailscale.env, if there is one, has settings for a test's private control server.
[ -f /etc/tailscale.env ] && . /etc/tailscale.env
mkdir -p /run/tailscale /var/lib/tailscale
chmod 700 /var/lib/tailscale
while :; do
    /oscar/bin/tailscaled --tun=userspace-networking --statedir=/var/lib/tailscale --socket=/run/tailscale/tailscaled.sock \
        --port=41641 --no-logs-no-support --socks5-server=127.0.0.1:1055 &
    echo $! > /run/tailscale/tailscaled.pid
    wait $!
    echo "tailscaled exited with status $?; starting it again in 5 s"
    sleep 5
done
