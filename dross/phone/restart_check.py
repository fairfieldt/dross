#!/usr/bin/env python3
"""Restart the phone's services on the running phone and check that each comes back (DRIVER-RESTART.md).

Run it on the Mac the phone is plugged into, with the phone up in normal use (an image from phone/shell_image.py
without --probe) and its image's directory at hand:

    python3 dross/phone/restart_check.py --image target/IMAGE --serial 26f89353 --out results/.../restart-N

The kernel log is read the whole time from the phone's USB console (usb_console.py --rejoin), which comes back by
itself after dwc3d restarts, so the log keeps going through the steps that take the link down. Then, in order:

1. For phone-buttonsd, oscar-phone-status and btd: `ship.py --restart NAME --file IMAGE/NAME.elf`, the image's own
   build shipped (init stops the run and starts the shipped file), then `initctl kill NAME`, a crash with no stop.
2. dwc3d: `initctl restart dwc3d` (a stop and a handoff), then `initctl kill dwc3d` (a crash: the kernel halts the
   core and releases the SMMU bank), then `ship.py --restart dwc3d --file IMAGE/dwc3d.elf`. After each, the console
   and SSH must come back on their own.

Each step's log lines are checked against what DRIVER-RESTART.md says it does. The record is OUT/restart.json;
the console text is OUT/console.log. Exit status 0 if every step passed.
"""
import argparse
import json
import re
import subprocess
import sys
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import usb_host  # noqa: E402

SHIP = HERE.parent / 'desktop/tools/ship.py'
CONSOLE = HERE / 'usb_console.py'
# What must follow each step in the kernel log, in order; and what must not appear while it runs.
SERVICES = ('phone-buttonsd', 'oscar-phone-status', 'btd')
NEVER = ['ERR arm source', 'keys are off', 'panicked at', 'panic on cpu', 'could not bring the USB link back']
EXPECT = {
    ('phone-buttonsd', 'ship'): ['service phone-buttonsd: restarting for initctl', 'service phone-buttonsd: exited with 0',
                                 'service phone-buttonsd: start {n}, shipped'],
    ('oscar-phone-status', 'ship'): ['service oscar-phone-status: restarting for initctl', 'phone-status: stopping',
                                     'service oscar-phone-status: start {n}, shipped', 'phone-status: battery='],
    ('btd', 'ship'): ['service btd: restarting for initctl', 'service btd: start {n}, shipped',
                      'serving bluetooth/control'],
    ('dwc3d', 'restart'): ['service dwc3d: restarting for initctl', 'usb: stopping for init; leaving the bus',
                           'usb: off the bus for the next run, halted=1', 'service dwc3d: stopped with a handoff',
                           'smmu: Usb domain CB', 'released: its holder has gone and its master has stopped',
                           'service dwc3d: start {n}', 'usb: run {n}; console from log record',
                           'smmu: Usb domain CB', 'passes to a new holder', 'usb: SMMU bank back after',
                           'usb: configured'],
    ('dwc3d', 'kill'): ['service dwc3d: ended for initctl with no stop request, as a crash',
                        'released: its holder has gone and its master has stopped', 'service dwc3d: start {n}',
                        'passes to a new holder', 'usb: configured'],
    ('dwc3d', 'ship'): ['service dwc3d: restarting for initctl', 'usb: off the bus for the next run, halted=1',
                        'service dwc3d: start {n}, shipped', 'passes to a new holder', 'usb: configured'],
}
for name in SERVICES:
    EXPECT[(name, 'kill')] = [f'service {name}: ended for initctl with no stop request, as a crash',
                              f'service {name}: start {{n}}']


def in_order(text, markers):
    """The first marker not found after the previous one, or None if all were."""
    at = 0
    for marker in markers:
        found = text.find(marker, at)
        if found < 0:
            return marker
        at = found + len(marker)
    return None


def main(argv=None):
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument('--image', type=Path, required=True, help="the running image's directory: its NAME.elf builds")
    p.add_argument('--key', type=Path, default=Path.home() / '.config/dross/oneplus-6t/phone-client',
                   help="root's key on the phone (default the 6T's; ~/.config/dross/oneplus-6/phone-client for the 6)")
    p.add_argument('--serial', help='the phone, by its USB serial string (with two phones attached)')
    p.add_argument('--out', type=Path, required=True, help='new directory for the record and the console text')
    p.add_argument('--only', choices=['services', 'dwc3d'], help='only these steps')
    p.add_argument('--back', type=float, default=90, help='seconds a step has to show all its lines')
    a = p.parse_args(argv)
    out = a.out.resolve()
    out.mkdir(parents=True, exist_ok=False)
    key = a.key.expanduser().resolve()
    console_log = out / 'console.log'
    # The stream, from before the first step to the end; only this child is ever stopped.
    console = subprocess.Popen([sys.executable, str(CONSOLE), '--out', str(console_log), '--rejoin', '120', '--read', '3600',
                                *(['--serial', a.serial] if a.serial else [])], stdout=subprocess.DEVNULL)
    record = {'image': str(a.image), 'serial': a.serial, 'steps': []}
    try:
        deadline = time.monotonic() + 60
        while time.monotonic() < deadline and (not console_log.exists() or console_log.stat().st_size == 0):
            time.sleep(0.5)
        if not console_log.exists() or console_log.stat().st_size == 0:
            raise SystemExit('restart_check: no console text in 60 s; is the phone up in normal use?')

        def host():
            found = usb_host.find(usb_host.listing(usb_host.ioreg) or [], a.serial)
            address = usb_host.phone_address(found[1][0], found[0].get('USB Serial Number')) if found and found[1] else None
            return f'{address}%{found[1][0]}' if address else None

        def ssh(command, timeout=120):
            target = host()
            if not target:
                return None, 'no interface'
            result = subprocess.run(usb_host.ssh_command(key, target.split('%')[0], target.split('%')[1], '-o', 'BatchMode=yes')
                                    + [command], capture_output=True, text=True, timeout=timeout)
            return result.returncode, result.stdout + result.stderr

        def starts(name):
            """How many runs the service has had: init's own count (`initctl list`), else the console's lines, which
            start where this reader joined."""
            status, listed = ssh('/usr/bin/initctl list', timeout=30)
            for line in (listed or '').splitlines() if status == 0 else []:
                fields = line.split()
                if len(fields) >= 7 and fields[1] == 'service' and fields[6] == name and fields[4].isdigit():
                    return int(fields[4])
            text = console_log.read_text(errors='replace')
            runs = [int(n) for n in re.findall(rf'service {re.escape(name)}: start (\d+)', text)]
            return max(runs, default=1)

        def step(name, how):
            before = len(console_log.read_text(errors='replace'))
            n = starts(name) + 1
            began = time.monotonic()
            if how == 'ship':
                # A build already shipped this boot (an earlier check) would be the same file: ship.py would see
                # nothing to do. Take it away first; init leaves the running program alone when its file goes.
                ssh(f'rm -f /tmp/services/{name}', timeout=30)
                command = [sys.executable, str(SHIP), '--host', host() or '', '--key', str(key), '--restart', name,
                           '--file', str(a.image / f'{name}.elf')]
                done = subprocess.run(command, capture_output=True, text=True, timeout=300)
                said = done.stdout + done.stderr
            else:
                status, said = ssh(f'/usr/bin/initctl {how} {name}')
            markers = [m.replace('{n}', str(n)) for m in EXPECT[(name, how)]]
            missing = markers[0]
            while time.monotonic() - began < a.back:
                text = console_log.read_text(errors='replace')[before:]
                missing = in_order(text, markers)
                if missing is None:
                    break
                time.sleep(1)
            text = console_log.read_text(errors='replace')[before:]
            # SSH must answer again: the link (dwc3d) and the network came back.
            status, answer = None, ''
            while time.monotonic() - began < a.back + 60:
                status, answer = ssh('echo back', timeout=20)
                if status == 0 and 'back' in answer:
                    break
                time.sleep(2)
            bad = [line for line in text.splitlines() if any(word in line for word in NEVER)]
            result = {'service': name, 'how': how, 'run': n, 'seconds': round(time.monotonic() - began, 1),
                      'missing': missing, 'ssh_back': status == 0, 'bad_lines': bad[:20], 'said': said.strip()[-2000:]}
            result['pass'] = missing is None and status == 0 and not bad
            record['steps'].append(result)
            print(f"restart_check: {name} {how}: {'pass' if result['pass'] else 'FAIL'} in {result['seconds']} s"
                  + (f'; missing {missing!r}' if missing else '') + ('' if status == 0 else '; no SSH')
                  + (f'; {len(bad)} bad lines' if bad else ''), flush=True)

        if a.only in (None, 'services'):
            for name in SERVICES:
                step(name, 'ship')
                step(name, 'kill')
        if a.only in (None, 'dwc3d'):
            for how in ('restart', 'kill', 'ship'):
                step('dwc3d', how)
    finally:
        time.sleep(3)
        console.terminate()
        console.wait(timeout=10)
        record['passed'] = bool(record['steps']) and all(s['pass'] for s in record['steps'])
        (out / 'restart.json').write_text(json.dumps(record, indent=1) + '\n')
    print(f"restart_check: {'pass' if record['passed'] else 'FAIL'}; record {out / 'restart.json'}")
    return 0 if record['passed'] else 1


if __name__ == '__main__':
    sys.exit(main())
