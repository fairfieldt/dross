#!/usr/bin/env python3
"""Check a hallow desktop's power wiring before it is installed: its init.conf and, if it is running, its log.

  power_checklist.py --init-conf PATH            the image's init.conf (cargo xtask image hallow output)
  power_checklist.py --host root@hallow-dross    the running system's kernel log over SSH (read-only)

Both can be given. Exit status 0 only if every item passes. Items: the SMC owner's event route (power button,
lid), powerd's broker registration (the read-only `power` service the tray reads), the shell route (`reboot` and
`poweroff` over SSH), the SPMI grant (PMU shutdown flag for power-off), the session end through powerd, and with
Wi-Fi and the display their suspend participants; then, live, the log lines that show each of those came up.
"""
import argparse
from pathlib import Path
import subprocess
import sys

KEY = Path.home() / '.config/dross/apple-m2-20261110/aarch64/test-client'
CONF = [
    ('SMC events route to powerd', lambda c: c.count('@smcevents=events') == 2),
    ('powerd registers its power service', lambda c: '@poweradmin=services/broker-admin' in c and '@poweradmin=admin/power' in c),
    ('desktop view can read power', lambda c: 'power:power' in c),
    ('reboot/poweroff from a shell reach powerd', lambda c: '@unix-power=power-menu/unix' in c),
    ('SMC owner has the SPMI grant', lambda c: '@resource/apple-smc-spmi=spmi' in c),
    ('session ends through powerd', lambda c: '\nreboot powersystem\n' in c and '@sessiondone=session' in c),
    ('a session end that hangs still resets (watchdog told)',
     lambda c: '@watchdogend=watchdog' in c and '@watchdogend=ending' in c),
    ('Wi-Fi is a suspend participant (Wi-Fi images)',
     lambda c: 'apple-pcie-link %mode=wifi' not in c or ('@wifisuspend=participant/wifi' in c and '@wifisuspend=power-participant' in c)),
    ('display is a suspend participant (display images)',
     lambda c: 'service apple-dcpd ' not in c or ('@dcpsuspend=participant/display' in c and '@dcpsuspend=power-participant' in c)),
]
LOG = [
    ('SMC notifications enabled', lambda k: 'SMC: notifications enabled' in k),
    ('powerd ready (registration done)', lambda k: 'require powerready 5000 7265616479: Ok("ready")' in k),
    ('battery read', lambda k: 'powerd: battery ' in k),
    ('system power sampled', lambda k: 'SMC: system power ' in k),
    ('no powerd or SMC owner panic', lambda k: not any(('powerd' in l or 'apple-smc' in l) and 'panicked' in l for l in k.splitlines())),
]


def report(name, checks, text):
    ok = True
    for label, check in checks:
        passed = check(text)
        ok &= passed
        print(f'{"PASS" if passed else "FAIL"}  {name}: {label}')
    return ok


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--init-conf', type=Path)
    parser.add_argument('--host', help='e.g. root@hallow-dross')
    args = parser.parse_args()
    if not args.init_conf and not args.host:
        parser.error('give --init-conf, --host or both')
    ok = True
    if args.init_conf:
        ok &= report('init.conf', CONF, args.init_conf.read_text())
    if args.host:
        kmsg = subprocess.run(['ssh', '-T', '-o', 'BatchMode=yes', '-o', 'ConnectTimeout=8', '-o', 'IdentitiesOnly=yes',
                               '-i', str(KEY), args.host, '/usr/bin/kmsg'],
                              capture_output=True, timeout=60).stdout.decode(errors='replace')
        if not kmsg:
            print('FAIL  log: no kernel log over SSH')
            return 1
        ok &= report('log', LOG, kmsg)
    return 0 if ok else 1


if __name__ == '__main__':
    sys.exit(main())
