export PATH=/oscar/bin:/usr/local/bin:/bin:/usr/bin:/usr/sbin HOME=/root
TS="tailscale --socket=/run/tailscale/tailscaled.sock"
UP="$TS up --login-server=http://10.0.2.2:8080 --auth-key=file:/etc/tailnet-authkey"
SOCKS=127.0.0.1:1055
bounded() { "$@" 2>&1 & c=$!; ( sleep ${LIMIT:-60}; kill $c 2>/dev/null ) & w=$!; wait $c; r=$?; kill $w 2>/dev/null; echo "TAILNET EXIT[$*]=$r"; return $r; }
node() { $TS status --json 2>/dev/null | grep '"PublicKey"' | head -1; }
running() { $TS status --json 2>/dev/null | grep -q '"BackendState": "Running"'; }
await() { i=0; until "$@"; do i=$((i+1)); [ $i -gt ${TRIES:-90} ] && return 1; sleep 1; done; return 0; }
listening() { $TS version --daemon >/dev/null 2>&1; }
# With a TUN device (run.sh ... tun) programs reach peers directly, and there is no firewall for tailscaled to set up.
if [ -f /etc/tailnet-tun ]; then SOCKS=direct; UP="$UP --netfilter-mode=off"; fi
