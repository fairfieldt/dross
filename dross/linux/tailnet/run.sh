#!/bin/bash
# Stock tailscaled on dross against a private tailnet: linux/tailnet/run.sh [direct|derp] [dross|linux] [proxy|tun]
#
# `tun` runs the client's tailscaled with a TUN device (--tun=tailscale0, netd/LINKS.md) instead of its own network stack and
# SOCKS5 proxy: programs reach the peer directly, by its MagicDNS name, and the native fetch through the proxy is left out.
# Two guests under KVM, joined only by a QEMU socket link on this machine's loopback, with no other network. The Linux guest
# runs Tailscale's testcontrol, a DERP relay, STUN and a peer. The other guest is dross, or Linux as the baseline. tailscale and
# tailscaled run only in those guests, and nothing can reach a real control server, relay or tailnet. `derp` makes both ends
# relay everything. On dross it then kills tailscaled, reboots, and fetches over TLS from a native program through the proxy.
# Needs a Linux machine with KVM, cpio, its own /boot kernel and e1000 module, and what build-linux.sh and unix/build.sh leave.
# Logs: target/tailnet/MODE-CLIENT-{peer,client,reboot}.log. Exits 0 if all held. With `tun`, STRESS=1 keeps the console
# loaded throughout the lookups: a lookup may be late while it is, but must not be lost.
# DHCP_DELAY=SECONDS: dross takes its address by DHCP from the peer, which starts answering only that long after it boots,
# so tailscaled starts with no address and no route, as on a laptop whose network comes late; it must come up when the
# lease does (netd/LINKS.md, opcode 10). Logs are MODE-dross-LINK-dhcp-*.
set -u
mode=${1:-direct}; client=${2:-dross}; link=${3:-proxy}
cd "$(dirname "$0")/../.."
dross=$PWD
d=$dross/target/tailnet
mkdir -p "$d/keys" "$d/bin"
version=1.104.5
tarball=tailscale_${version}_amd64.tgz
sha=720cbbccbfc03d8b55df72afc19e5a72e31b0f65934700aa6fa38074d4ad7bf7
[ -f "$d/$tarball" ] || curl -fsSL -o "$d/$tarball" "https://pkgs.tailscale.com/stable/$tarball"
echo "$sha  $d/$tarball" | sha256sum -c --quiet - || exit 1
tar -xzf "$d/$tarball" -C "$d"
tailscale=$d/tailscale_${version}_amd64
export GOROOT=$dross/unix/target/go-1.27.3/go GOOS=linux GOARCH=amd64 CGO_ENABLED=0 GOTOOLCHAIN=local GOPATH=$d/gopath GOCACHE=$d/gocache GOFLAGS=-trimpath
go=$GOROOT/bin/go
for program in ctrl sbx linuxinit; do
    (cd linux/tailnet && "$go" build -o "$d/bin/$program" "./$program") || exit 1
done
unset GOROOT GOOS GOARCH CGO_ENABLED GOTOOLCHAIN GOPATH GOCACHE GOFLAGS
keys=$d/keys
[ -f "$keys/authkey" ] || head -c 20 /dev/urandom | od -An -tx1 | tr -d ' \n' > "$keys/authkey"
[ -f "$keys/ca.pem" ] || "$d/bin/sbx" mkcert "$keys" webb3.tdf.sh
for name in client host; do
    [ -f "$keys/$name" ] || ssh-keygen -q -t ed25519 -N '' -C test-only -f "$keys/$name"
done
python3 unix/stage-hw.py --host-key "$keys/host" --authorized-keys "$keys/client.pub" > /dev/null || exit 1
environment() {
    cat <<ENV
export TS_CONTROL_IS_PLAINTEXT_HTTP=1 TS_PANIC_IF_HIT_MAIN_CONTROL=1 TS_DISABLE_PORTMAPPER=1 TS_ASSUME_NETWORK_UP_FOR_TEST=1
export TS_NETCHECK_GENERATE_204_URL=http://10.0.2.2:8080/generate_204 TS_DEBUG_PERMIT_HTTP_C2N=1 TS_LOGS_DIR=/tmp
ENV
    [ "$mode" != derp ] || echo 'export TS_DEBUG_ALWAYS_USE_DERP=true'
}
common_files() { # DIR
    mkdir -p "$1/oscar/bin" "$1/test" "$1/etc" "$1/var/lib/tailscale" "$1/root"
    cp "$tailscale/tailscaled" "$tailscale/tailscale" "$1/oscar/bin/"
    cp linux/tailnet/guest/*.sh "$1/test/"
    cp desktop/oscar/tailscale.sh "$1/etc/tailscale.sh"
    # The proxy runs measure tailscaled on its own stack, as before the TUN link.
    [ "$link" = tun ] || sed -i -e 's/^tun=tailscale0$/tun=userspace-networking/' -e 's/^proxy=$/proxy=--socks5-server=127.0.0.1:1055/' "$1/etc/tailscale.sh"
    environment > "$1/etc/tailscale.env"
    cp "$keys/authkey" "$1/etc/tailnet-authkey"
    mkdir -p "$1/usr/local/bin"
    cp "$d/bin/sbx" "$1/usr/local/bin/"
    printf '127.0.0.1 localhost\n' > "$1/etc/hosts"
}
kernel_release=$(uname -r)
nettools=$dross/target/nettools/x86_64/bin
if [ "$link" = tun ] && [ ! -x "$nettools/curl" ]; then python3 linux/nettools/build.py --arch x86_64 > "$d/nettools.log" 2>&1 || exit 1; fi
linux_root() { # DIR ADDRESS SCRIPT
    local r=$1
    rm -rf "$r"; mkdir -p "$r/run" "$r/tmp"
    tar -xf target/linux/rootfs.tar -C "$r"
    common_files "$r"
    # The Linux guests have no /dev/net/tun: tailscaled runs on its own stack there, as it always has.
    sed -i -e 's/^tun=tailscale0$/tun=userspace-networking/' -e 's/^proxy=$/proxy=--socks5-server=127.0.0.1:1055/' "$r/etc/tailscale.sh"
    cp "$d/bin/ctrl" "$r/usr/local/bin/"
    cp "$d/bin/linuxinit" "$r/init"
    [ ! -x "$nettools/iperf3" ] || cp "$nettools/iperf3" "$r/usr/local/bin/"
    xz -dc "/lib/modules/$kernel_release/kernel/drivers/net/ethernet/intel/e1000/e1000.ko.xz" > "$r/e1000.ko"
    echo "$2" > "$r/etc/tailnet-ip"
    cp "$keys/client" "$r/etc/tailnet-client-key"; cp "$keys/host.pub" "$r/etc/tailnet-host-pub"
    cp "$keys/leaf.pem" "$keys/leaf.key" "$r/etc/" ; mv "$r/etc/leaf.pem" "$r/etc/tailnet-leaf.pem"; mv "$r/etc/leaf.key" "$r/etc/tailnet-leaf.key"
    [ -e "$r/bin/sh" ] || ln -s busybox "$r/bin/sh"
    cp "linux/tailnet/guest/$3" "$r/test/suite.sh"
    [ -z "${DHCP_DELAY:-}" ] || [ "$3" != peer.sh ] || echo "${DHCP_DELAY}s" > "$r/etc/tailnet-dhcp"
    chmod 600 "$r/etc/tailnet-client-key" "$r/etc/hostkey.pem" "$r/root/.ssh/authorized_keys"
    chmod 700 "$r/root" "$r/root/.ssh"
    (cd "$r" && find . | cpio -o -H newc --quiet --owner=0:0 | gzip -1)
}
linux_guest() { # IMAGE SMP MEMORY NETDEV [MAC]
    local mac=${5:+,mac=$5}
    qemu-system-x86_64 -machine q35 -accel kvm -cpu IvyBridge,+x2apic -smp "$2",sockets=1,threads=2 -m "$3" \
        -kernel "/boot/vmlinuz-$kernel_release" -initrd "$1" -append 'console=ttyS0 panic=-1 quiet' \
        -serial stdio -display none -no-reboot -netdev "socket,id=net0,$4" -device "e1000,netdev=net0$mac"
}
tag=$mode-$client; [ "$link" = proxy ] || tag=$tag-$link
[ -z "${DHCP_DELAY:-}" ] || tag=$tag-dhcp
started=$(date +%s)
port=$((47200 + RANDOM % 500))
linux_root "$d/root-peer" 10.0.2.2 peer.sh > "$d/root-peer.cpio.gz"
timeout 900 bash -c "$(declare -f linux_guest); kernel_release=$kernel_release; linux_guest '$d/root-peer.cpio.gz' 8 3G listen=127.0.0.1:$port 52:54:00:12:34:57" > "$d/$tag-peer.log" 2>&1 &
peer=$!
sleep 2
if [ "$client" = linux ]; then
    linux_root "$d/root-client" 10.0.2.15 client.sh > /dev/null
    sed -i '1a sh /etc/rc >/tmp/rc.log 2>\&1 \&\nsh /etc/tailscale.sh 2>\&1 \&' "$d/root-client/test/suite.sh"
    (cd "$d/root-client" && find . | cpio -o -H newc --quiet --owner=0:0 | gzip -1) > "$d/root-client.cpio.gz"
    timeout 600 bash -c "$(declare -f linux_guest); kernel_release=$kernel_release; linux_guest '$d/root-client.cpio.gz' 12 4G connect=127.0.0.1:$port" > "$d/$tag-client.log" 2>&1
else
    source_root=$d/extra
    rm -rf "$source_root"; common_files "$source_root"
    lease=
    if [ -n "${DHCP_DELAY:-}" ]; then
        lease=' %dhcp=1'
        # As on a laptop: tailscaled finds out when the network is up, rather than being told it always is.
        sed -i 's/ TS_ASSUME_NETWORK_UP_FOR_TEST=1//' "$source_root/etc/tailscale.env"
    fi
    netcheck='native-check oscar-webb3-netcheck 0 @tailnetfetch=network @module/tailnet-ca=ca %epoch=$boot-epoch %proxy=127.0.0.1:1055 %webb3=webb3.tdf.sh:8443 %webb3-at=sbx-peer.sandbox.ts.net:8443 %fetch=/big'
    resolver=
    if [ "$link" = tun ]; then
        touch "$source_root/etc/tailnet-tun"
        # STRESS=1: bursts of console output, megabytes at a time, and goroutine dumps, all through the lookups below.
        [ "${STRESS:-0}" = 1 ] && touch "$source_root/etc/tailnet-stress"
        # tailscaled keeps the resolver it finds as MagicDNS's upstream, and won't take over a missing resolv.conf.
        printf 'nameserver 10.0.2.2\n' > "$source_root/etc/resolv.conf"
        cp "$nettools/curl" "$nettools/iperf3" "$nettools/netbox" "$source_root/usr/local/bin/"
        # A native program with no proxy: netd's resolver sends the MagicDNS name to 100.100.100.100 through tailscale0.
        resolver=' @tailnetresolve=native/resolver %dns-server=10.0.2.2'
        netcheck='native-check oscar-webb3-netcheck 0 @tailnetfetch=network @tailnetresolve=resolver @module/tailnet-ca=ca %epoch=$boot-epoch %webb3=webb3.tdf.sh:8443 %webb3-at=sbx-peer.sandbox.ts.net:8443 %fetch=/big'
    fi
    python3 linux/mkroot.py "$d/root.img" 2048 target/linux/rootfs.tar "$source_root" > /dev/null
    (cd desktop && cargo build -p oscar-webb3 --no-default-features --features app --bin oscar-webb3-netcheck --release --target x86_64-unknown-none) > "$d/$tag-netcheck-build.log" 2>&1 || exit 1
    cp desktop/target/x86_64-unknown-none/release/oscar-webb3-netcheck target/linux/
    cp "$keys/ca.pem" target/linux/tailnet-ca
    cp unix/target/native/x86_64-unknown-none/release/unix-nic unix/target/native/x86_64-unknown-none/release/unix-netd target/linux/
    cat > "$d/init.conf" <<CONF
check-timeout 580000
channel disk
channel rootup
channel ethernet
channel netready
channel tailnetfetch
channel tailnetresolve
netservice net
native unix-nic @ethernet=ethernet
native unix-netd @ethernet=ethernet @net=service @netready=ready @tailnetfetch=native/connect$resolver$lease
native usbd @disk=block
native fsd @disk=block @rootfs=service @rootup=ready %writable=1 %epoch=\$boot-epoch
root rootfs rootup 60000
wait netready 60000
start /bin/busybox sh /etc/rc
$(grep -F 'etc/tailscale.sh' desktop/oscar/boot-indite.conf)
check /bin/sh 0 /test/client.sh
$netcheck
reboot
CONF
    export KERNEL_FEATURES=unix PROFILE=release INIT_CONF=$d/init.conf
    BUILD_ONLY=1 ./run-qemu.sh > "$d/$tag-build.log" 2>&1 || exit 1
    disk=(-drive "if=none,id=stick,format=raw,file=$d/root.img" -device usb-storage,bus=xhci.0,drive=stick -netdev "socket,id=net0,connect=127.0.0.1:$port" -device e1000,netdev=net0)
    PREBUILT=1 SMP=${SMP:-12} MEM=${MEM:-4G} TIMEOUT=600 ./run-qemu.sh "${disk[@]}" > "$d/$tag-client.log" 2>&1
    PREBUILT=1 SMP=${SMP:-12} MEM=${MEM:-4G} TIMEOUT=300 ./run-qemu.sh "${disk[@]}" > "$d/$tag-reboot.log" 2>&1
fi
took=$(( $(date +%s) - started ))
kill "$peer" 2>/dev/null; wait "$peer" 2>/dev/null
cd "$d"
failed=0
held() { # NAME FILE PATTERN
    line=$(grep -a -m1 -E "$3" "$2" 2>/dev/null | sed -E 's/^\[ *[0-9.]+\] unixd: [a-z]+: //' | cut -c1-150)
    if [ -n "$line" ]; then echo "PASS $1: $line"; else echo "FAIL $1: nothing like /$3/ in $2"; failed=$((failed+1)); fi
}
c=$tag-client.log p=$tag-peer.log
held login "$c" 'control: RegisterReq: got response; nodeKeyExpired=false, machineAuthorized=true'
held map "$c" 'TAILNET-CLIENT-SEES-PEER'
held DERP "$c" 'magicsock: derp-1 connected|via DERP\(sandbox\)'
if [ -n "${DHCP_DELAY:-}" ]; then
    held "tailscaled started before the lease" "$c" 'link state: interfaces\.State\{defaultRoute= ifs=\{\}'
    held "DHCP lease" "$c" 'netd: DHCP bound 10\.0\.2\.15'
    held "tailscaled heard of the lease" "$c" 'State\{defaultRoute=eth0'
fi
if [ "$mode" = derp ]; then held "relayed" "$c" 'pong from sbx-peer .* via DERP\(sandbox\)'; else held "WireGuard, direct" "$c" 'pong from sbx-peer .* via 10\.0\.2\.2:41641'; fi
held "active path" "$c" 'sbx-peer .*active; (direct|relay)'
if [ "$link" = tun ]; then
    held "no policy routing" "$c" 'running without policy routing'
    held "TUN link" "$c" 'TAILNET-TUN "TUN": true'
    held "TCP to a peer by name, through the TUN" "$c" 'SBX RESULT socks-echo'
    held "ping a peer by name" "$c" 'TAILNET-PING .* 0% packet loss'
    held "curl a peer by name" "$c" 'TAILNET-CURL 200 1048576'
    held "MagicDNS once a second throughout, no misses" "$c" 'SBX RESULT dns-loop n=[1-9][0-9]+ miss=0 '
    [ "${STRESS:-0}" = 1 ] && held "console stress throughout" "$c" 'TAILNET-STRESS burst [2-9]'
    # Only the test's own kill -9 (status 137) may end tailscaled.
    if grep -a "tailscaled exited with status" "$c" | grep -qv "status 137"; then
        echo "FAIL tailscaled ended by itself: $(grep -a 'tailscaled exited with status' "$c" | grep -v 'status 137' | head -1 | cut -c1-120)"; failed=$((failed+1))
    else
        echo "PASS tailscaled ran until the test ended it"
    fi
    if grep -aq "TAILNET-DNS-MISS" "$c"; then
        echo "FAIL C library lookups of a peer by name: $(grep -ac TAILNET-DNS-MISS "$c") missed"; failed=$((failed+1))
    else
        echo "PASS C library lookups of a peer by name throughout, no misses"
    fi
else
    held "SOCKS5 to a peer" "$c" 'SBX RESULT socks-echo'
fi
held "inbound SSH" "$p" 'SBX ssh authenticated to indite-oscar:22'
held "command over SSH" "$p" 'SBX ssh exec err=<nil>'
held "restart" "$c" 'TAILNET-RESTART same node, running'
if [ "$client" = dross ]; then
    held "reboot, no auth key" "$tag-reboot.log" 'TAILNET-REBOOT running with no auth key'
    held "reboot, same node" "$tag-reboot.log" 'TAILNET-REBOOT same node'
    how="through the proxy"; [ "$link" = proxy ] || how="by MagicDNS name through netd"
    held "native fetch $how" "$c" 'netcheck: fetched 200 1048576 bytes'
    held "native fetch after a reboot" "$tag-reboot.log" 'netcheck: fetched 200 1048576 bytes'
fi
grep -a -h -E 'SBX RESULT' "$c" "$p" | sed -E 's/^.*SBX RESULT/RESULT/' | cut -c1-140
grep -a -h -E 'TAILNET-(PING round-trip|CURL|(IPERF|LINK)-[A-Z]+ .*(sender|receiver)|(IPERF|LINK)-[A-Z]+-CPU)' "$c" | sed -E 's/^.*TAILNET-/RESULT /' | cut -c1-140
echo "$tag: $failed failed in ${took}s"
exit "$failed"
