#!/usr/bin/env python3
"""Check a hallow desktop's power wiring before it is installed: its init.conf and, if it is running, its log.

  power_checklist.py --init-conf PATH            the image's init.conf (cargo xtask image hallow output)
  power_checklist.py --host root@hallow-dross-1  the running system's kernel log over SSH (read-only)
  power_checklist.py --bundle PATH               a built desktop.bundle, before it is booted: its init.conf and the
                                                 safety nets in its programs (runners refuse to boot without them)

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


# Safety nets every hallow boot needs (#2019): a RAM test session nobody reaches in 180 s, or that hears no remote
# traffic for 600 s, resets itself to the gate; a session end that hangs still resets.
BUNDLE_CONF = [
    ('watchdog hears the session end and remote traffic', lambda c: '@watchdogend=ending' in c and '@watchdogend=watchdog' in c),
    ('unixd reaches powerd', lambda c: '@unix-power=power-menu/unix' in c),
]
BUNDLE_PROGRAMS = [
    ('apple-watchdog has the reach and silence resets', 'apple-watchdog', b'no remote traffic for 600 s'),
    ('powerd forwards remote traffic', 'powerd', b'a remote login reached this session'),
    ('unixd reports remote traffic', 'unixd', b'remote login reported to powerd'),
]


def bundle_contents(path):
    """init.conf and every program in a desktop.bundle, including those relocated into rootfs.tar."""
    import io
    import tarfile
    sys.path.insert(0, str(Path(__file__).resolve().parents[2] / 'rv64'))
    from pack import unpack
    modules = unpack(path.read_bytes())
    entries = modules[0] if isinstance(modules, tuple) else modules
    files = {name: bytes(data) for name, data in entries.items()}
    root = files.get('rootfs.tar')
    if root:
        with tarfile.open(fileobj=io.BytesIO(root)) as tar:
            for member in tar.getmembers():
                if member.isfile() and member.name.lstrip('./').startswith('usr/lib/dross/modules/'):
                    files.setdefault(member.name.rsplit('/', 1)[1], tar.extractfile(member).read())
    return files


def check_bundle(path):
    files = bundle_contents(path)
    ok = report('bundle', BUNDLE_CONF, files.get('init.conf', b'').decode(errors='replace'))
    for label, program, marker in BUNDLE_PROGRAMS:
        passed = marker in files.get(program, b'')
        ok &= passed
        print(f'{"PASS" if passed else "FAIL"}  bundle: {label}')
    return ok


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
    parser.add_argument('--host', help='e.g. root@hallow-dross-1')
    parser.add_argument('--bundle', type=Path, help='a built desktop.bundle')
    args = parser.parse_args()
    if not args.init_conf and not args.host and not args.bundle:
        parser.error('give --init-conf, --host or --bundle')
    ok = True
    if args.bundle:
        ok &= check_bundle(args.bundle)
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
