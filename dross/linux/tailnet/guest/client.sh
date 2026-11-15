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
# Under console stress this script's own lines go to a file until the stress ends, then to the console: in the meantime
# the console's queue overflows and drops lines, and these are what the test reads.
[ -f /etc/tailnet-stress ] && exec 3>&1 > /tmp/client.out 2>&1
# With a TUN link, MagicDNS once a second through it, from now until the restart below, through all the transfers.
if [ -f /etc/tailnet-tun ]; then
    sbx dnsloop 100.100.100.100:53 sbx-peer.sandbox.ts.net /tmp/dns-stop \
        /oscar/bin/tailscale --socket=/run/tailscale/tailscaled.sock debug daemon-goroutines &
    # And the C library's way, as ping and curl resolve: resolv.conf's servers and search list, A and AAAA at once.
    ln -sf /usr/local/bin/netbox /tmp/ping
    ( until [ -f /tmp/dns-stop ]; do
        /tmp/ping -c 1 -W 1 sbx-peer > /tmp/ping-out 2>&1
        grep -q "bad address" /tmp/ping-out && echo "TAILNET-DNS-MISS libc lookup of sbx-peer failed at $(cut -d' ' -f1 /proc/uptime) s"
        sleep 1
    done ) &
    # Console stress: every 20 s, eight writers of 256 KiB of lines each (a program's whole burst allowance), far more
    # than the serial console takes in that time, and a goroutine dump.
    if [ -f /etc/tailnet-stress ]; then
        # The console drops lines under the load, so the kernel log's copy keeps any crash for the end.
        ( grep -a -E -A 80 "BADWRITE|: panic:|fatal error:" /dev/kmsg > /tmp/kmsg-catch ) &
        ( n=0; until [ -f /tmp/dns-stop ]; do
            n=$((n + 1)); echo "TAILNET-STRESS burst $n at $(cut -d' ' -f1 /proc/uptime) s"
            for w in 1 2 3 4 5 6 7 8; do
                awk -v id=$n.$w 'BEGIN { for (i = 0; i < 2600; i++) print "TAILNET-STRESS " id " " i " console load: the quick brown fox jumps over the lazy dog 0123456789" }' >&3 &
            done
            $TS debug daemon-goroutines >&3 2>&1
            i=0; while [ $i -lt 20 ] && [ ! -f /tmp/dns-stop ]; do sleep 1; i=$((i + 1)); done
        done ) &
        stress=$!
    fi
fi
$TS status
LIMIT=30 bounded $TS ping -c 5 --until-direct=false sbx-peer
# The peer's SSH test (inbound) first, alone: run alongside the bulk transfers below, its upload measured those instead.
done_ssh() { [ -f /tmp/ssh-done ]; }
TRIES=240 await done_ssh && echo TAILNET-INBOUND-SSH-DONE
LIMIT=90 bounded sbx socks $SOCKS sbx-peer:5000 15s
if [ -f /etc/tailnet-tun ]; then
    # Where tailscaled's goroutines wait after the bulk transfer, in case the path stalled.
    $TS debug daemon-goroutines > /tmp/goroutines 2>&1; grep -E '^goroutine|tun\.|magicsock|wireguard-go/device|syscall\.|^[a-z]' /tmp/goroutines | sed 's/^/TAILNET-G /' | head -600
    # Through tailscale0 by MagicDNS name, with no proxy: ICMP, HTTPS and iperf3 both ways.
    ln -sf /usr/local/bin/netbox /tmp/ping
    LIMIT=30 bounded /tmp/ping -c 20 sbx-peer | sed 's/^/TAILNET-PING /'
    LIMIT=60 bounded curl -sk -o /dev/null -w 'TAILNET-CURL %{http_code} %{size_download} bytes in %{time_total} s\n' https://sbx-peer:8443/big
    # iperf3 both ways through the tailnet, and over the link itself (the peer's own address, no tailscale) to compare,
    # each with the CPU time tailscaled, unixd and netd spent on it (clock ticks).
    ticks() { # NAME: user+system ticks of the processes called NAME
        t=0
        for f in /proc/[0-9]*/comm; do
            read -r n < "$f" 2>/dev/null
            [ "$n" = "$1" ] || continue
            read -r l < "${f%comm}stat" 2>/dev/null
            set -- $1 $l
            t=$(( t + ${15} + ${16} ))
        done
        echo $t
    }
    measure() { # LABEL TARGET [-R]
        label=$1; shift
        a=$(ticks tailscaled) b=$(ticks unixd) c=$(ticks unix-netd)
        LIMIT=30 bounded iperf3 -4 -c "$@" -t 10 | sed "s/^/TAILNET-$label /"
        echo "TAILNET-$label-CPU tailscaled $(( $(ticks tailscaled) - a )) unixd $(( $(ticks unixd) - b )) netd $(( $(ticks unix-netd) - c )) ticks"
    }
    measure IPERF-SEND sbx-peer
    measure IPERF-RECEIVE sbx-peer -R
    measure LINK-SEND 10.0.2.2
    measure LINK-RECEIVE 10.0.2.2 -R
fi
$TS status --json | grep -E '"(HostName|Relay|CurAddr|RxBytes|TxBytes|LastHandshake)"' | head -14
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
touch /tmp/dns-stop; sleep 3
if [ -n "${stress:-}" ]; then
    # The stress ends, the console works off what it queued, and this script's lines go to it.
    i=0; while kill -0 $stress 2>/dev/null && [ $i -lt 60 ]; do sleep 1; i=$((i + 1)); done
    sleep 60
    exec 1>&3 2>&3; cat /tmp/client.out
    sed 's/^/TAILNET-KMSG /' /tmp/kmsg-catch | head -400
fi
kill -9 $(cat /run/tailscale/tailscaled.pid)
sleep 1
TRIES=60 await running && [ "$(node)" = "$(cat /var/lib/tailscale/test-node)" ] && echo "TAILNET-RESTART same node, running" || echo "TAILNET FAIL after a restart"
LIMIT=60 bounded sbx echo $SOCKS sbx-peer:5000
grep -E "VmRSS|Threads" /proc/$(cat /run/tailscale/tailscaled.pid)/status
exit 0
