#!/usr/bin/env python3
"""RAM test of stage 1's trial logic (m1n1_trial) on hallow, writing nothing to the internal SSD.

PAYLOAD is a v5 chainloading m1n1 with `chainload=<DROSSBOOT>;dross/boot-ram.bin;dross/rollback;dross/boot.bin;
dross/boot-ram.bin`: the trial marker is a file DROSSBOOT already has, so the trial branch is taken, and boot.bin
(the installed 00230e67, whose own gate stops at the proxy while the cable is in) stands in for previous.bin.
  last-ok      PMU count 0 at dispatch: stage 1 loads boot-ram.bin as a trial; its desktop answers SSH
  last-failed  count set to 1 at dispatch (one failed start): stage 1 loads "previous" (boot.bin), whose gate
               gives the proxy instead of a desktop, and the count reads 0 there: stage 1 read and cleared it
Each ends with the 60 s watchdog returning hallow to the installed proxy, claimed. Under a hallow lease.
Usage: trial-test.py --payload P --out DIR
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
from hallow_gate import PRIMARY, proxy_up, claim_when_up, ensure_proxy
import hallow_host

ROOT = HERE.parents[1]
KEY = Path.home() / '.config/dross/apple-m2-20261110/aarch64/test-client'


def dispatch(tools, payload, out, extra=()):
    receipt = out / 'armed.json'
    with (out / 'dispatch.log').open('wb') as log:
        status = subprocess.run([tools / 'venv/bin/python', '-B', HERE / 'ram_payload_client.py', '--tools', tools,
                                 '--payload', payload, '--expected-sha', hashlib.sha256(payload.read_bytes()).hexdigest(),
                                 '--port', PRIMARY, '--armed', receipt, *extra], stdout=log, stderr=subprocess.STDOUT,
                                timeout=300).returncode
    if status != 0 or not receipt.exists():
        raise RuntimeError(f'dispatch failed ({status}); see {out}/dispatch.log')
    return json.loads(receipt.read_text())


def ssh(command, timeout=15):
    result = None
    for address in hallow_host.names():
        argv = ['/usr/bin/ssh', '-i', str(KEY), '-o', 'IdentitiesOnly=yes', '-o', 'BatchMode=yes', '-o', 'ConnectTimeout=4',
                '-o', 'StrictHostKeyChecking=no', '-o', 'UserKnownHostsFile=/dev/null', '-o', 'LogLevel=ERROR',
                'root@' + address, command]
        try:
            result = subprocess.run(argv, capture_output=True, timeout=timeout)
        except subprocess.TimeoutExpired:
            result = None
        if result is not None and result.returncode == 0:
            return result
    return result


def pmu_count(tools):
    """The PMU boot-failure count, read through the running proxy (no stock setup, which would clear it)."""
    sys.path.insert(0, str(tools / 'vendor/m1n1/proxyclient'))
    from m1n1.proxy import UartInterface, M1N1Proxy
    from m1n1.proxyutils import ProxyUtils
    from m1n1.hw.pmu import PMU
    iface = UartInterface(PRIMARY)
    try:
        proxy = M1N1Proxy(iface, debug=False)
        iface.nop()
        pmu = PMU(ProxyUtils(proxy))
        return pmu.spmi.read8(pmu.reg, pmu.node.info_leg__scrpad[0] + 2)
    finally:
        iface.dev.close()


def wait_gone(armed, limit=15):
    while time.monotonic() < armed + limit and proxy_up():
        time.sleep(0.05)


def last_ok(args, out, proxyclient):
    record = {'case': 'last-ok'}
    receipt = dispatch(args.tools, args.payload, out)
    armed = receipt['monotonic']
    record['panic_counter'] = receipt.get('panic_counter')
    for _ in range(25):
        result = ssh('cat /proc/uptime; uname -a')
        if result is not None and result.returncode == 0:
            record['ssh_seconds'] = round(time.monotonic() - armed, 2)
            break
        time.sleep(2)
    record['recovered'] = claim_when_up(proxyclient, armed + 180)
    record['recovered_seconds'] = round(time.monotonic() - armed, 2)
    record['passed'] = 'ssh_seconds' in record and record['recovered']
    return record


def last_failed(args, out, proxyclient):
    record = {'case': 'last-failed'}
    receipt = dispatch(args.tools, args.payload, out, ['--set-panic-count', '1'])
    armed = receipt['monotonic']
    record['panic_counter'] = receipt.get('panic_counter')
    wait_gone(armed)
    # boot.bin's own gate (today's installed format) stops at the proxy with the cable in: that is "previous".
    record['previous_proxy'] = claim_when_up(proxyclient, armed + 40)
    record['previous_proxy_seconds'] = round(time.monotonic() - armed, 2)
    record['count_after'] = pmu_count(args.tools) if record['previous_proxy'] else None
    result = ssh('true', timeout=8)
    record['desktop_answered'] = result is not None and result.returncode == 0
    wait_gone(time.monotonic(), 90)
    record['recovered'] = claim_when_up(proxyclient, armed + 180)
    record['recovered_seconds'] = round(time.monotonic() - armed, 2)
    record['passed'] = (record['previous_proxy'] and record['count_after'] == 0 and not record['desktop_answered']
                        and record['recovered'])
    return record


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument('--tools', type=Path, default=ROOT / 'target/independent-tools', help='dispatching host tools')
    p.add_argument('--payload', type=Path, required=True)
    p.add_argument('--out', type=Path, required=True)
    p.add_argument('--repeat', type=int, default=2, help='last-failed runs in a row (no Recovery in between)')
    args = p.parse_args()
    if args.out.exists() or 'results' not in args.out.parts:
        p.error('--out must be a new directory under results/')
    proxyclient = args.tools / 'vendor/m1n1/proxyclient'
    args.out.mkdir(parents=True)
    ensure_proxy(proxyclient)
    plan = [('last-ok', last_ok)] + [(f'last-failed-{n + 1}', last_failed) for n in range(args.repeat)]
    summary = []
    for name, case in plan:
        out = args.out / name
        out.mkdir()
        try:
            record = case(args, out, proxyclient)
        except Exception as error:
            record = {'case': name, 'stopped': f'{type(error).__name__}: {error}', 'passed': False}
        (out / 'record.json').write_text(json.dumps(record, indent=2, default=str) + '\n')
        summary.append(record)
        print(json.dumps(record, default=str), flush=True)
        if not record.get('passed'):
            break
    (args.out / 'summary.json').write_text(json.dumps(summary, indent=2, default=str) + '\n')
    sys.exit(0 if len(summary) == len(plan) and all(r.get('passed') for r in summary) else 1)


if __name__ == '__main__':
    main()
