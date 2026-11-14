#!/usr/bin/env python3
"""RAM test of the installed stage 1's claim gate (m1n1_installed v4) on hallow, with the cable plugged in.

PAYLOAD is a v4 chainloading m1n1 + the gate marker + `chainload=<DROSSBOOT>;dross/boot-ram.bin` (a 60 s session
desktop). Each case RAM-loads it through the installed proxy with ram_payload_client.py (60 s watchdog guard):
  unclaimed  nobody claims: the gate's ports come and go, stage 1 chainloads boot-ram.bin, and the desktop answers
             SSH; the watchdog then brings hallow back, and this claims the gate
  claimed    this claims the gate as its ports appear: they stay, the proxy answers, and it is the v4 build; the
             watchdog then brings hallow back, claimed again
  chained    with --chained-boot: RAM-boots that boot.bin itself (the bytes DROSSBOOT is to get; chained marker,
             no gate) and checks the desktop over SSH, then restarts it over SSH and claims the gate
Read-only on the internal SSD. Under a hallow lease. Usage: gate-test.py --payload P --chain-tools T --out DIR
"""
import argparse
import hashlib
import json
from pathlib import Path
import subprocess
import sys
import time

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from hallow_gate import PRIMARY, SECONDARY, ports, proxy_up, claim_when_up, ensure_proxy
from m1n1_installed import PRODUCT, claim_proxy
from m1n1_symbols import base_offsets, symbols, file_bytes

ROOT = HERE.parents[1]
KEY = Path.home() / '.config/dross/apple-m2-20261110/aarch64/test-client'
ADDRESS = '192.168.0.206'


def dispatch(tools, payload, out):
    receipt = out / 'armed.json'
    with (out / 'dispatch.log').open('wb') as log:
        status = subprocess.run([tools / 'venv/bin/python', '-B', HERE / 'ram_payload_client.py', '--tools', tools,
                                 '--payload', payload, '--expected-sha', hashlib.sha256(payload.read_bytes()).hexdigest(),
                                 '--port', PRIMARY, '--armed', receipt], stdout=log, stderr=subprocess.STDOUT,
                                timeout=300).returncode
    if status != 0 or not receipt.exists():
        raise RuntimeError(f'dispatch failed ({status}); see {out}/dispatch.log')
    return json.loads(receipt.read_text())['monotonic']


# Wired, Wi-Fi, Tailscale: a desktop missing one link still answers on another.
ADDRESSES = (ADDRESS, '192.168.0.27', '100.127.3.7')


def ssh(command, timeout=15, addresses=ADDRESSES):
    result = None
    for address in addresses:
        argv = ['/usr/bin/ssh', '-i', str(KEY), '-o', 'IdentitiesOnly=yes', '-o', 'BatchMode=yes', '-o', 'ConnectTimeout=3',
                '-o', 'StrictHostKeyChecking=no', '-o', 'UserKnownHostsFile=/dev/null', '-o', 'LogLevel=ERROR',
                'root@' + address, command]
        try:
            result = subprocess.run(argv, capture_output=True, timeout=timeout)
        except subprocess.TimeoutExpired:
            result = None
        if result is not None and result.returncode == 0:
            return result
    return result


def watch_ports(record, armed, until):
    last = None
    while time.monotonic() < until:
        now = ports()
        if now != last:
            record.setdefault('port_changes', []).append({'seconds': round(time.monotonic() - armed, 2), 'ports': now})
            last = now
        time.sleep(0.1)


def running_build(chain_tools):
    """True when the running proxy's rust_load_image is the v4 build's, byte for byte."""
    build = chain_tools / 'vendor/m1n1/build'
    entry, _ = base_offsets(build, ['rust_load_image'])['rust_load_image']
    code = file_bytes((build / 'm1n1.elf').read_bytes(), symbols(build / 'm1n1.elf')['rust_load_image'][0], 64)
    sys.path.insert(0, str(chain_tools / 'vendor/m1n1/proxyclient'))
    from m1n1.proxy import UartInterface, M1N1Proxy
    iface = UartInterface(PRIMARY)
    try:
        proxy = M1N1Proxy(iface, debug=False)
        iface.nop()
        return iface.readmem(proxy.get_base() + entry, 64) == code
    finally:
        iface.dev.close()


def recover(record, proxyclient, armed):
    # The 60 s guard fires (or the requested restart ends the session); iBoot starts the installed stage 1, whose
    # gate this claims. SSH polling across three addresses can take minutes, so the window runs from now too.
    back = claim_when_up(proxyclient, max(armed + 180, time.monotonic() + 150))
    record['recovered_seconds'] = round(time.monotonic() - armed, 2) if back else None
    if not back:
        raise RuntimeError('hallow did not come back to the installed proxy')


def unclaimed(args, out, proxyclient, record):
    armed = dispatch(args.tools, args.payload, out)
    watch_ports(record, armed, armed + 12)
    for _ in range(20):
        result = ssh('cat /proc/uptime; uname -a')
        if result is not None and result.returncode == 0:
            record['ssh_seconds'] = round(time.monotonic() - armed, 2)
            record['ssh'] = result.stdout.decode(errors='replace')
            break
        time.sleep(2)
    recover(record, proxyclient, armed)
    seen = [change['ports'].get(PRIMARY) for change in record.get('port_changes', [])]
    record['passed'] = PRODUCT in seen and 'ssh_seconds' in record


def claimed(args, out, proxyclient, record):
    armed = dispatch(args.tools, args.payload, out)
    # The dispatching proxy's own ports go first; then claim the new gate as it appears.
    while time.monotonic() < armed + 10 and proxy_up():
        time.sleep(0.05)
    record['claimed'] = claim_when_up(proxyclient, armed + 30)
    record['claimed_seconds'] = round(time.monotonic() - armed, 2)
    watch_ports(record, armed, armed + record['claimed_seconds'] + 8)
    record['stayed'] = proxy_up()
    record['v4_build'] = running_build(args.chain_tools) if record['stayed'] else False
    record['ssh_refused'] = (ssh('true', timeout=8) or subprocess.CompletedProcess([], 1)).returncode != 0
    # The claimed v6 proxy stays up until the 60 s guard resets the machine: wait for it to go before claiming the
    # installed one, or the next dispatch meets an armed timer.
    while time.monotonic() < armed + 120 and proxy_up():
        time.sleep(0.2)
    recover(record, proxyclient, armed)
    record['passed'] = record['claimed'] and record['stayed'] and record['v4_build'] and record['ssh_refused']


def chained(args, out, proxyclient, record):
    record['boot_bin_sha256'] = hashlib.sha256(args.chained_boot.read_bytes()).hexdigest()
    armed = dispatch(args.tools, args.chained_boot, out)
    for _ in range(30):
        result = ssh('cat /proc/uptime; uname -a; ip -4 addr 2>/dev/null | grep inet; /usr/bin/kmsg /tmp/gate-k.log; '
                     'grep -a -m2 -i "watchdog:" /tmp/gate-k.log; grep -a -i -m20 "panic\\|failed\\|refus\\|netd" /tmp/gate-k.log')
        if result is not None and result.returncode == 0:
            record['ssh_seconds'] = round(time.monotonic() - armed, 2)
            record['ssh'] = result.stdout.decode(errors='replace')
            break
        time.sleep(2)
    if 'ssh_seconds' in record:
        ssh('reboot', timeout=20)
        record['restart_requested_seconds'] = round(time.monotonic() - armed, 2)
    recover(record, proxyclient, armed)
    record['passed'] = 'ssh_seconds' in record


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument('--tools', type=Path, default=ROOT / 'target/independent-tools', help='dispatching host tools')
    p.add_argument('--chain-tools', type=Path, required=True, help='the v4 chainloading build in PAYLOAD')
    p.add_argument('--payload', type=Path, required=True)
    p.add_argument('--chained-boot', type=Path, help='a chained boot.bin to RAM-boot as a third case')
    p.add_argument('--bundle', type=Path, help='the desktop.bundle inside --chained-boot, checked by power_checklist.py '
                                              '--bundle before anything boots (the reach and silence resets)')
    p.add_argument('--out', type=Path, required=True)
    p.add_argument('--cases', default='unclaimed,claimed,chained', help='which cases, in order')
    args = p.parse_args()
    if args.out.exists() or 'results' not in args.out.parts:
        p.error('--out must be a new directory under results/')
    if args.chained_boot and 'chained' in args.cases.split(','):
        # Every desktop booted on hallow must carry the safety nets (#2019, 2026-11-14), as run.py checks.
        if not args.bundle:
            p.error('--chained-boot needs --bundle, for power_checklist.py')
        if subprocess.run([sys.executable, HERE / 'power_checklist.py', '--bundle', args.bundle]).returncode != 0:
            p.error(f'power_checklist.py refuses {args.bundle}')
    proxyclient = args.tools / 'vendor/m1n1/proxyclient'
    sys.path.insert(0, str(proxyclient))
    args.out.mkdir(parents=True)
    ensure_proxy(proxyclient)
    summary = []
    known = {'unclaimed': unclaimed, 'claimed': claimed, 'chained': chained}
    cases = [(name, known[name]) for name in args.cases.split(',') if name != 'chained' or args.chained_boot]
    for name, case in cases:
        out = args.out / name
        out.mkdir()
        # A case fills `record` as it goes, so a stop keeps what it saw before (whether SSH answered, say).
        record = {'case': name}
        try:
            case(args, out, proxyclient, record)
        except Exception as error:
            record.update(stopped=f'{type(error).__name__}: {error}', passed=False)
        (out / 'record.json').write_text(json.dumps(record, indent=2, default=str) + '\n')
        summary.append(record)
        print(json.dumps({k: v for k, v in record.items() if k not in ('port_changes', 'ssh')}), flush=True)
        if 'stopped' in record:
            break
    (args.out / 'summary.json').write_text(json.dumps(summary, indent=2, default=str) + '\n')
    sys.exit(0 if all(r.get('passed') for r in summary) and len(summary) == len(cases) else 1)


if __name__ == '__main__':
    main()
