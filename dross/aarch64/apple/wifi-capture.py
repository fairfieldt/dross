#!/usr/bin/env python3
"""Run a Hallow packet and stream the guest kernel log over SSH: wired when the packet pins its address.

One SSH session re-snapshots kmsg every two seconds for as long as the guest
runs, reconnecting if the session drops, so a stall or reset still leaves the
log up to that point. The newest complete snapshot is `kmsg.log`.

  python3 dross/aarch64/apple/wifi-capture.py --ticket N \\
      --inputs target/wifi-packet-N --out RESULTS/apple-m2/.../run-N
"""
import argparse
import json
from pathlib import Path
import re
import subprocess
import threading
import time

import hallow_host

ROOT = Path(__file__).resolve().parents[2]
CHECKOUT = ROOT.parent
REMOTE = r'''b=/bin/busybox
i=0
while [ $i -lt 400 ]; do
  /usr/bin/kmsg /tmp/wifi-stream.log >/dev/null 2>&1
  echo "=== SNAPSHOT $i"
  $b cat /proc/uptime
  $b cat /tmp/wifi-stream.log
  for s in /proc/[0-9]*/status; do
    case "$($b head -1 $s)" in *apple-pcie-li*|*unix-netd*) echo "=== MEM $($b cat /proc/uptime) $($b grep -E '^(Name|VmRSS)' $s | $b tr '\n\t' '  ')";; esac
  done
  echo "=== END $i"
  i=$((i+1))
  $b sleep INTERVAL
done
'''


def redact(text):
    """Remove the configured network's name and secret, if any appear."""
    path = Path.home() / '.config/dross/wifi-test.json'
    if path.exists():
        c = json.loads(path.read_text())
        for secret in (c.get('password'), c.get('ssid')):
            if secret:
                text = text.replace(secret, '[REDACTED]')
    return text


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument('--ticket', type=int, required=True)
    ap.add_argument('--inputs', type=Path, required=True)
    ap.add_argument('--out', type=Path, required=True)
    ap.add_argument('--start', type=float, default=6.0, help='seconds after watchdog arming to start SSH')
    ap.add_argument('--runtime', type=int, default=100, help='seconds the guest feeds the watchdog before shutdown')
    ap.add_argument('--interval', type=int, default=1, help='seconds between log snapshots (memory is sampled with each)')
    a = ap.parse_args()
    inputs, out = a.inputs.resolve(), a.out.resolve()
    if out.exists() or 'results' not in out.parts:
        ap.error('--out must be a new directory under results/')
    out.mkdir(parents=True)
    # The guest must feed the watchdog for --runtime; a 0 runtime keeps the loader's 60 s timer.
    tools = CHECKOUT / 'target/apple-m2'
    credentials = Path.home() / '.config/dross/apple-m2-20261110/aarch64'
    ticket = str(a.ticket)
    command = ['gpuq', '--on', 'hallow', 'run', ticket, '--',
               str(tools / 'venv/bin/python'), '-u', str(ROOT / 'aarch64/apple/run.py'),
               str(inputs / 'kernel.Image'), '--initrd', str(inputs / 'desktop.bundle'),
               '--tools', str(tools), '--ticket', ticket, '--runtime', str(a.runtime),
               '--port', '/dev/cu.usbmodemRP40JV9R5W1', '--out', str(out / 'hardware'), '--no-camera']
    child = subprocess.Popen(command, cwd=CHECKOUT, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
    # The raw stream stays outside results/; only redacted copies are saved.
    raw = CHECKOUT / 'target/wifi-capture' / out.name / 'stream.raw'
    raw.parent.mkdir(parents=True, exist_ok=True)
    stream = raw

    def capture():
        armed = None
        while child.poll() is None and armed is None:
            log = out / 'hardware/native.log'
            if log.exists():
                m = re.search(r'host-monotonic=([0-9.]+)', log.read_text(errors='replace'))
                armed = float(m[1]) if m else None
            time.sleep(.1)
        if armed is None:
            return
        while child.poll() is None and time.monotonic() < armed + a.start:
            time.sleep(.1)
        # The packet's own wired address when its init.conf pins one (the cohort recipe does), else hallow's names.
        conf = (inputs / 'init.conf').read_text() if (inputs / 'init.conf').exists() else None
        attempt = 0
        while child.poll() is None:
            attempt += 1
            names = hallow_host.names(conf)
            target = names[(attempt - 1) % len(names)]
            ssh = ['gpuq', '--on', 'hallow', 'run', ticket, '--', 'ssh', '-T',
                   '-o', 'BatchMode=yes', '-o', 'ConnectTimeout=5', '-o', 'IdentitiesOnly=yes',
                   '-o', 'IdentityAgent=none', '-o', 'ServerAliveInterval=2', '-o', 'ServerAliveCountMax=3',
                   '-o', 'StrictHostKeyChecking=yes', '-o', 'HostKeyAlias=hallow-m2-native',
                   '-o', 'UserKnownHostsFile=' + str(credentials / 'known_hosts'),
                   '-i', str(credentials / 'test-client'), 'root@' + target, REMOTE.replace('INTERVAL', str(a.interval))]
            started = time.monotonic()
            with stream.open('ab') as f:
                f.write(f'\n### attempt {attempt} at +{started - armed:.1f}s\n'.encode())
                f.flush()
                try:
                    subprocess.run(ssh, stdout=f, stderr=subprocess.STDOUT, timeout=600)
                except subprocess.TimeoutExpired:
                    pass
                f.write(f'\n### attempt {attempt} ended at +{time.monotonic() - armed:.1f}s\n'.encode())
            time.sleep(1)

    worker = threading.Thread(target=capture)
    worker.start()
    with (out / 'driver.log').open('w') as log:
        for line in child.stdout:
            print(line, end='', flush=True)
            log.write(line)
            log.flush()
    status = child.wait()
    worker.join()
    text = stream.read_bytes().decode(errors='replace') if stream.exists() else ''
    text = redact(text)
    (out / 'stream.log').write_text(text)
    # The raw stream can hold the firmware console's echo of the passphrase.
    if stream.exists():
        stream.unlink()
    snaps = re.findall(r'=== SNAPSHOT (\d+)\n([0-9.]+)[^\n]*\n(.*?)\n=== END \1\n', text, re.S)
    if snaps:
        (out / 'kmsg.log').write_text(snaps[-1][2] + '\n')
        print(f'Last complete snapshot at guest uptime {snaps[-1][1]}s; {len(snaps)} snapshots')
    else:
        print('No complete kmsg snapshot')
    raise SystemExit(status)


if __name__ == '__main__':
    main()
