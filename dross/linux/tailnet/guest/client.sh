#!/bin/sh
# dross, or the Linux baseline: tailscaled started as boot-indite.conf starts it. The first boot enrolls and measures, kills
# tailscaled to see it come back, and reboots. The second has only what's on the disk.
. /test/common.sh
echo TAILNET-CLIENT-BEGIN $(uname -r)
await listening || echo "TAILNET FAIL no socket"
if [ -f /var/lib/tailscale/test-node ]; then
    TRIES=60 await running && echo "TAILNET-REBOOT running with no auth key"
    [ "$(node)" = "$(cat /var/lib/tailscale/test-node)" ] && echo "TAILNET-REBOOT same node" || echo "TAILNET FAIL another node after a reboot"
    $TS status
    LIMIT=30 bounded $TS ping -c 3 --until-direct=false sbx-peer
    LIMIT=60 bounded sbx echo $SOCKS sbx-peer:5000
    exit 0
fi
s=$(date +%s)
bounded $UP --hostname=indite-oscar
echo TAILNET-UP-TOOK $(( $(date +%s) - s ))s
$TS ip -4
[ -f /etc/tailnet-tun ] && echo TAILNET-TUN $($TS status --json | grep '"TUN"') && cat /etc/resolv.conf
sees() { $TS status 2>/dev/null | grep -q sbx-peer; }
await sees && echo TAILNET-CLIENT-SEES-PEER
$TS status
LIMIT=30 bounded $TS ping -c 5 --until-direct=false sbx-peer
LIMIT=90 bounded sbx socks $SOCKS sbx-peer:5000 15s
$TS status --json | grep -E '"(HostName|Relay|CurAddr|RxBytes|TxBytes|LastHandshake)"' | head -14
done_ssh() { [ -f /tmp/ssh-done ]; }
TRIES=240 await done_ssh && echo TAILNET-INBOUND-SSH-DONE
$TS status
# What staying connected costs with nothing happening: the services' CPU time over 20 s, and everyone's.
sample() {
    read -r line < /proc/stat; echo "TAILNET-IDLE-$1 $line"
    for f in /proc/[0-9]*/comm; do
        read -r name < "$f" 2>/dev/null
        case "$name" in unixd|netd|unix-netd|tailscaled) read -r line < "${f%comm}stat"; echo "TAILNET-IDLE-$1 $line";; esac
    done
}
sample A; sleep 20; sample B
node > /var/lib/tailscale/test-node
kill -9 $(cat /run/tailscale/tailscaled.pid)
sleep 1
TRIES=60 await running && [ "$(node)" = "$(cat /var/lib/tailscale/test-node)" ] && echo "TAILNET-RESTART same node, running" || echo "TAILNET FAIL after a restart"
LIMIT=60 bounded sbx echo $SOCKS sbx-peer:5000
grep -E "VmRSS|Threads" /proc/$(cat /run/tailscale/tailscaled.pid)/status
exit 0
