#!/bin/sh
# The Linux guest: the private control server, relay and STUN, a tailnet peer, and what's to reach on it.
. /test/common.sh
ctrl 10.0.2.2 /etc/tailnet-authkey 2>&1 &
# run.sh DHCP_DELAY=...: the client's address, from here, late.
[ -f /etc/tailnet-dhcp ] && sbx dhcpd 10.0.2.15 10.0.2.2 10.0.2.2 "$(cat /etc/tailnet-dhcp)" &
sleep 1
sbx serve 127.0.0.1:5000 &
# For a TUN client's iperf3 (run.sh ... tun), when the network tools were built.
command -v iperf3 >/dev/null && iperf3 -s -D
sbx https 127.0.0.1:8443 /etc/tailnet-leaf.pem /etc/tailnet-leaf.key &
sh /etc/tailscale.sh 2>&1 &
await listening
bounded $UP --hostname=sbx-peer
sees() { $TS status 2>/dev/null | grep -q indite-oscar; }
TRIES=240 await sees
echo TAILNET-PEER-SEES-CLIENT
sleep 3
LIMIT=30 bounded $TS ping -c 5 --until-direct=false indite-oscar
sleep 1
LIMIT=150 bounded sbx ssh $SOCKS indite-oscar:22 /etc/tailnet-client-key /etc/tailnet-host-pub
$TS status
sleep 600
