#!/bin/sh
# Installed-boot diagnosis on hallow, under a hallow lease (gpuq --on hallow run ID -- this OUT). Read-only on the
# internal SSD: m1n1 reads DROSSBOOT; nothing is written. Starts and ends at the installed proxy.
#   1. stock chainloading m1n1, RAM-loaded as a proxy: time its read of dross/boot-ram.bin, check the bytes, restart
#   2. the same with the fast-read m1n1
#   3. two RAM chain boots with the fast stage 1 (dross/boot-ram.bin, 60 s session, 60 s watchdog), over SSH
#   4. one RAM chain boot of the installed dross/boot.bin with the rollback spec: its USB gate must answer
# Usage: chain-diagnose.sh OUT   (OUT: a new directory under results/)
set -u
out=$1
here=$(cd "$(dirname "$0")" && pwd)
dross=$(cd "$here/../.." && pwd)
cd "$dross"
[ -e "$out" ] && { echo "OUT exists"; exit 2; }
mkdir -p "$out"
spec='8ba673ce-7483-40a4-b417-94081283aa78;dross/boot-ram.bin'
expect=target/install-3/dross/boot-ram.bin
python=target/independent-tools/venv/bin/python
export M1N1DEVICE=/dev/cu.usbmodemRP40JV9R5W1

ports() {
  $python -c "
from serial.tools import list_ports
print([(p.device, p.description) for p in list_ports.comports() if p.vid == 0x1209 and p.pid == 0x316d])"
}

# Wait up to $1 seconds for both proxy ports.
wait_proxy() {
  i=0
  while [ $i -lt "$1" ]; do
    n=$(ports | grep -o "m1n1 uartproxy" | wc -l)
    [ "$n" -ge 2 ] && return 0
    sleep 1; i=$((i + 1))
  done
  return 1
}

probe() {   # $1 tools, $2 name
  echo "== $2 $(date -u +%FT%TZ)"
  wait_proxy 10 || { echo "no proxy before $2"; exit 1; }
  ports
  (. "$1/host-tools.env"; $1/venv/bin/python "$1/vendor/m1n1/proxyclient/tools/chainload.py" -r "$1/vendor/m1n1/build/m1n1.bin") \
    > "$out/$2-load.log" 2>&1
  wait_proxy 30 || { echo "RAM proxy for $2 did not come up"; exit 1; }
  sleep 2
  $1/venv/bin/python -B "$here/chainload-probe.py" --tools "$1" --spec "$spec" --expect "$expect" --reboot \
    > "$out/$2.txt" 2>&1
  echo "probe exit $?"; grep '^{' "$out/$2.txt"
  sleep 5
  wait_proxy 120 || { echo "installed proxy did not return after $2"; exit 1; }
  ports
}

probe target/install-tools probe-stock
probe target/install-tools-fast probe-fast
echo "== chain boots $(date -u +%FT%TZ)"
$python -B "$here/run-independent-ram.py" --tools target/independent-tools --session target/install-3-fast/stage1-ram.bin \
  --session-seconds 60 --boots 2 --installed target/install-3-fast/stage1-gate.bin --out "$out/chain" > "$out/chain.out" 2>&1
echo "runner exit $?"
tail -3 "$out/chain.out"
ports
echo "== done $(date -u +%FT%TZ)"
