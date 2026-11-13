#!/usr/bin/env python3
"""Build a small J413 image that ends its session with a restart or power-off through powerd and the SMC.

The graph is init, apple-watchdog, apple-smc and powerd. After `run.py --runtime N` seconds the session watchdog
reports done; init finishes the disks and asks powerd for the action. If the machine is still running, init's kernel
fallback holds for 30 s and resets through the watchdog, so a power-off that worked is the only outcome where hallow
does not come back by itself. With --button, powerd also ends the session when the power button is pressed.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'rv64'))
from module import compact
from pack import pack, unpack

PROGRAMS = ['init', 'apple-watchdog', 'apple-smc', 'powerd', 'power-cpuload']


def configuration(action, button=False, load=False):
    smc = ('native apple-smc @resource/apple-smc-mailbox=mailbox %mailbox-base=$apple-smc-mailbox-base '
           '%mailbox-size=$apple-smc-mailbox-size @resource/apple-smc-sram=sram %sram-base=$apple-smc-sram-base '
           '%sram-size=$apple-smc-sram-size @smc=gpio @smcpower=power @smcready=ready '
           '%chip=$apple-smc-chip %board=$apple-smc-board @resource/apple-smc-spmi=spmi %spmi-base=$apple-smc-spmi-base %spmi-size=$apple-smc-spmi-size')
    power = 'native powerd @smcpower=smc @powerready=ready'
    end = 'reboot'
    if action != 'kernel':
        smc += ' @smcsystem=restart'
        power += ' @smcsystem=smc-system @powersystem=system'
        end = f'{action} powersystem'
    if button:
        smc += ' @smcevents=events'
        power += ' @smcevents=events @sessiondone=session'
    return '\n'.join([
        'channel sessiondone 2' if button else 'channel sessiondone', 'channel smcevents', 'channel smc', 'channel smcpower', 'channel smcready', 'channel smcsystem',
        'channel powersystem', 'channel powerready',
        'native apple-watchdog @resource/apple-watchdog=resource/mmio @sessiondone=done '
        '%base=$apple-watchdog-base %hz=$apple-watchdog-hz %seconds=$apple-watchdog-seconds',
        smc, 'require smcready 5000 7265616479',
        power, 'require powerready 5000 7265616479',
        # The fixed load runs instead of a session; the loader's 60 s watchdog bounds it.
        'native-check power-cpuload 0' if load else 'require sessiondone 90000000 646f6e65',
        end, '']) + '\n'


# Kept from the hallow desktop for a headless graph: power, USB networking, SSH and the log.
HEADLESS = ('channel ', 'netservice ', 'broker ', 'native apple-watchdog ', 'native apple-usbd ', 'native apple-smc ',
            'require smcready ', 'native powerd ', 'require powerready ', 'native unix-netd ', 'require netready ',
            'check /usr/sbin/dropbearconvert ', 'start /usr/sbin/dropbear ', 'check /usr/bin/kmsg ',
            'require sessiondone ', 'reboot ', 'native apple-dcpd ')


def headless(desktop, out, replace=(), load=0):
    """The hallow desktop build without its disk or session, for log captures over SSH (capture-network.py)."""
    lines = [line for line in (desktop / 'init.conf').read_text().splitlines()
             if line.replace('/usr/lib/dross/modules/', '').startswith(HEADLESS)]
    if load:
        # Sustained CPU load alongside the session, for thermal and throttling measurements.
        lines.insert(next(i for i, l in enumerate(lines) if l.startswith('require sessiondone ')),
                     f'native power-cpuload %chunks={load}')
    conf = '\n'.join(lines) + '\n'
    modules = unpack((desktop / 'desktop.bundle').read_bytes())
    (out / 'modules').mkdir(parents=True)
    parts = []
    for name, data in modules.items():
        if name == 'boot-epoch':
            continue
        path = out / 'modules' / name
        swap = dict(replace).get(name)
        path.write_bytes(conf.encode() if name == 'init.conf' else compact(Path(swap).read_bytes()) if swap else data)
        parts.append((name, path))
    if load:
        subprocess.run(['cargo', 'build', '--locked', '--offline', '--release', '--target', 'aarch64-unknown-none',
                        '-p', 'powerd'], cwd=ROOT, check=True)
        path = out / 'modules' / 'power-cpuload'
        path.write_bytes(compact((ROOT / 'target/aarch64-unknown-none/release/power-cpuload').read_bytes()))
        parts.append(('power-cpuload', path))
    (out / 'init.conf').write_text(conf)
    pack(out / 'desktop.bundle', sorted(parts), include_entropy=False)
    (out / 'kernel.Image').write_bytes((desktop / 'kernel.Image').read_bytes())


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--headless', type=Path, metavar='DESKTOP',
                        help='derive a disk-less, session-less graph from a hallow desktop build (target/hallow-image/desktop)')
    parser.add_argument('--soak', type=int, default=0, metavar='CHUNKS',
                        help='with --headless, run power-cpuload with CHUNKS alongside the session')
    parser.add_argument('--replace', action='append', default=[], metavar='NAME=ELF',
                        help='with --headless, swap one module for an A/B comparison')
    parser.add_argument('--action', choices=['reboot', 'poweroff', 'kernel'],
                        help='kernel: the existing watchdog path, as a control')
    parser.add_argument('--load', action='store_true',
                        help='run power-cpuload instead of a session (run.py --runtime 0); time to m1n1 measures it')
    parser.add_argument('--button', action='store_true', help='a power-button press also ends the session')
    parser.add_argument('--out', type=Path, required=True, help='new directory under this checkout target/')
    args = parser.parse_args()
    out = args.out.resolve()
    if not out.is_relative_to(ROOT / 'target') or out.exists():
        parser.error('--out must be a new directory under target/')
    if args.headless:
        headless(args.headless.resolve(), out, [item.split('=', 1) for item in args.replace], args.soak)
        print((out / 'init.conf').read_text())
        return
    if not args.action:
        parser.error('--action is required')
    (out / 'modules').mkdir(parents=True)
    target = ROOT / 'target'

    def run(command, env=None):
        subprocess.run(command, cwd=ROOT, check=True, env={**os.environ, **(env or {})})

    run(['cargo', 'build', '--locked', '--offline', '--release', '--target', 'aarch64-unknown-none',
         *[a for p in PROGRAMS if p != 'power-cpuload' for a in ('-p', p)]])
    modules = {}
    for name in PROGRAMS:
        path = out / 'modules' / name
        path.write_bytes(compact((target / 'aarch64-unknown-none/release' / name).read_bytes()))
        modules[name] = path
    conf = out / 'init.conf'
    conf.write_text(configuration(args.action, args.button, args.load))
    modules['init.conf'] = conf
    pack(out / 'desktop.bundle', sorted(modules.items()), include_entropy=False)
    run(['cargo', 'build', '--locked', '--offline', '--release', '--config', 'profile.release.debug=0',
         '--target', 'aarch64-unknown-none-softfloat', '-p', 'dross'], {'DROSS_A64_INIT': str(modules['init'])})
    run(['python3', 'aarch64/image.py', str(target / 'aarch64-unknown-none-softfloat/release/dross'),
         str(out / 'kernel.Image')])
    sha = lambda p: hashlib.sha256(Path(p).read_bytes()).hexdigest()
    record = {
        'source': subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=ROOT, text=True).strip(),
        'dirty': bool(subprocess.check_output(['git', 'status', '--porcelain'], cwd=ROOT, text=True)),
        'action': args.action, 'button': args.button, 'load': args.load, 'init_conf': conf.read_text(),
        'files': {p.name: sha(p) for p in [out / 'kernel.Image', out / 'desktop.bundle', *modules.values()]},
    }
    (out / 'image.json').write_text(json.dumps(record, indent=2) + '\n')
    print(json.dumps(record['files'], indent=2))


if __name__ == '__main__':
    main()
