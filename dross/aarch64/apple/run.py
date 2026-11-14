#!/usr/bin/env python3
"""Run a watchdog-bounded native test, retaining panel captures and the observed proxy recovery."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import time
from held_observation import admit as admit_observed
from m1n1_installed import installed_proxy, claim_proxy
from hallow_gate import ensure_proxy
from observed_reset_qualification import admit as admit_observed_reset
from restart_qualification import admit as admit_restart
from urgent_low_qualification import admit as admit_urgent, MARKER as URGENT_MARKER

ROOT = Path(__file__).resolve().parents[2]
# apple-watchdog feeds for 45 seconds after the session deadline while init
# drains owners. If that fails, the 60-second hardware timer still needs time
# to expire, followed by the installed proxy's boot/USB enumeration.
RECOVERY_GRACE_SECONDS = 45 + 60 + 20


SAFETY_NETS = [
    ('the 180 s reach reset (apple-watchdog)', b'no remote login reached this session in 180 s'),
    ('the 600 s silence reset (apple-watchdog)', b'no remote traffic for 600 s'),
    ('remote-traffic reports (powerd)', b'powerd: a remote login reached this session'),
]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('image', type=Path)
    parser.add_argument('--initrd', type=Path)
    parser.add_argument('--runtime', type=int, default=0, help='interactive desktop lifetime in seconds, followed by clean shutdown')
    parser.add_argument('--open-session', action='store_true',
                        help='a session with no end time: return once the desktop is handed off, leaving it running')
    parser.add_argument('--no-camera', action='store_true', help='Skip host camera captures.')
    parser.add_argument('--tools', type=Path, default=ROOT / 'target/apple-m2')
    parser.add_argument('--ticket', type=int, required=True)
    parser.add_argument('--port', required=True, help='verified hallow primary m1n1 serial port')
    parser.add_argument('--power-off', action='store_true',
                        help='the session ends by powering off: pass if m1n1 stays away for the recovery window, then wait for a power-button start')
    parser.add_argument('--out', type=Path, required=True, help='new evidence directory under the primary results/')
    parser.add_argument('--restart-qualification', type=Path, help='exact compile-time qualification build manifest')
    parser.add_argument('--urgent-low-qualification', type=Path, help='exact private LOW/control build manifest')
    parser.add_argument('--urgent-low-elf', type=Path, help='exact ELF bound to the LOW/control Image')
    parser.add_argument('--agx-held-observation', type=Path, help='exact held-only wired observation manifest')
    parser.add_argument('--agx-observed-reset',type=Path,help='exact inhibited observed reset/control manifest')
    args = parser.parse_args()
    if not 0 <= args.runtime <= 86400:
        parser.error('--runtime must be between 0 and 86400 seconds')
    if args.open_session and (args.runtime or args.power_off or args.restart_qualification or args.urgent_low_qualification
                              or args.agx_held_observation or args.agx_observed_reset):
        parser.error('--open-session takes no --runtime, --power-off or qualification profile')
    if args.runtime or args.open_session:
        if not args.initrd:
            parser.error('--runtime needs an application bundle with apple-watchdog')
        # desktop.py relocates apple-watchdog into the root archive; older bundles carry it as a module.
        sys.path.insert(0, str(ROOT / 'rv64'))
        from pack import unpack
        from root_modules import has_service
        try:
            watchdog = has_service(unpack(args.initrd.read_bytes()), 'apple-watchdog')
        except (ValueError, OSError, EOFError) as error:
            parser.error(f'Unreadable application bundle: {error}')
        if not watchdog:
            parser.error('Interactive bundle lacks apple-watchdog')
    if args.open_session:
        # An open session feeds the watchdog until it ends, so a boot whose network never comes up, or dies later,
        # needs the power button unless apple-watchdog carries the reach (180 s, 1a807674) and silence (600 s,
        # caf3aaf1) resets and powerd passes unixd's reports on. Their log lines are in the bundle's rodata.
        missing = [what for what, line in SAFETY_NETS if line not in args.initrd.read_bytes()]
        if missing:
            parser.error('An open session needs integration\'s safety nets; this bundle lacks: ' + ', '.join(missing)
                         + '. Merge current integration and rebuild.')
    for path in [args.image, *([args.initrd] if args.initrd else [])]:
        if not path.is_file():
            parser.error(f'Missing input: {path}')
    try:
        if sum(bool(v) for v in [args.urgent_low_qualification,args.restart_qualification,args.agx_held_observation,args.agx_observed_reset])>1:
            raise ValueError('Qualification profiles cannot be combined')
        urgent = admit_urgent(args.image, args.initrd, args.urgent_low_qualification, args.urgent_low_elf, args.runtime)
        observed_reset=admit_observed_reset(args.image,args.initrd,args.agx_observed_reset,args.runtime)
        qualification = admit_restart(args.image, args.initrd, args.restart_qualification, args.runtime) if not observed_reset else None
        observation = admit_observed(args.image,args.initrd,args.agx_held_observation,args.runtime)
    except (ValueError, KeyError, OSError, UnicodeError, TypeError) as error:
        parser.error(str(error))
    out = args.out.resolve()
    if 'results' not in out.parts or 'target' in out.parts or out.exists():
        parser.error('--out must be a new directory under results/, outside target/.')
    tools = args.tools.resolve()
    manifest = json.loads((tools / 'host-tools.json').read_text())
    from serial.tools import list_ports
    # The development cable stays in: claim the installed proxy, restarting the running dross if it's up.
    try:
        ensure_proxy(tools / 'vendor/m1n1/proxyclient', primary=args.port)
    except Exception as error:
        parser.error(f'No installed proxy: {error}')
    port = next((p for p in list_ports.comports() if p.device == args.port), None)
    if port is None or port.vid != 0x1209 or port.pid != 0x316d or not installed_proxy(port.description):
        parser.error('Start from the fresh installed proxy on the verified port.')
    out.mkdir(parents=True)
    metadata = {
        'source': subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=ROOT, text=True).strip(),
        'dirty': bool(subprocess.check_output(['git', 'status', '--porcelain'], cwd=ROOT, text=True)),
        'port': args.port, 'ticket': args.ticket, 'host_tools': manifest,
        'files': {str(path.resolve()): {'bytes': path.stat().st_size, 'sha256': hashlib.sha256(path.read_bytes()).hexdigest()}
                  for path in [args.image, *([args.initrd] if args.initrd else [])]},
        'native_result': 'Screen review required; handoff and recovery alone are not kernel/app acceptance.',
        'recovered': False,
        'requested_runtime_seconds': args.runtime,
        'restart_qualification': qualification,
        'agx_held_observation': observation,
        'agx_observed_reset': observed_reset,
        'urgent_low_qualification': urgent,
        'camera_capture_enabled': not args.no_camera,
        'observation_grace_seconds': RECOVERY_GRACE_SECONDS,
    }
    env = dict(os.environ, M1N1DEVICE=args.port, LLDDIR=manifest['proxy_linker_dir'])
    python = str(tools / 'venv/bin/python')
    source = tools / 'vendor/m1n1'

    def target(command, **kwargs):
        return subprocess.run(['gpuq', '--on', 'hallow', 'run', str(args.ticket), '--', *map(str, command)], env=env, check=True, **kwargs)

    try:
        preparing = time.monotonic()
        with (out / 'chainload.log').open('w') as log:
            target([python, '-u', source / 'proxyclient/tools/chainload.py', '-r', source / 'build/m1n1.bin'],
                   stdout=log, stderr=subprocess.STDOUT, timeout=40)
        time.sleep(2)
        command = [python, '-u', ROOT / 'aarch64/apple/probe.py', '--tools', tools, args.image.resolve()]
        if args.power_off and not args.runtime: raise RuntimeError('--power-off needs --runtime')
        if args.runtime: command += ['--runtime', str(args.runtime)]
        if args.open_session: command += ['--open-session']
        if args.restart_qualification: command += ['--restart-qualification', args.restart_qualification.resolve()]
        if args.agx_observed_reset: command += ['--agx-observed-reset',args.agx_observed_reset.resolve()]
        if args.agx_held_observation: command += ['--agx-held-observation',args.agx_held_observation.resolve()]
        if args.urgent_low_qualification: command += ['--urgent-low-qualification', args.urgent_low_qualification.resolve(), '--urgent-low-elf', args.urgent_low_elf.resolve()]
        if args.initrd: command += ['--initrd', args.initrd.resolve()]
        with (out / 'native.log').open('w') as log:
            target(command, stdout=log, stderr=subprocess.STDOUT, timeout=180)
        armed = re.search(r'host-monotonic=([0-9.]+)', (out / 'native.log').read_text())
        if not armed: raise RuntimeError('No watchdog arming timestamp in the handoff log')
        started = float(armed[1])
        metadata['watchdog_armed_monotonic'] = started
        metadata['preparation_seconds'] = started - preparing
        if args.open_session:
            metadata['open_session'] = True
            print('Native handoff accepted; the session stays up until it is ended on the machine.', flush=True)
            return
        print('Native handoff accepted; observing the panel and watchdog.', flush=True)
        captures = iter(()) if args.no_camera else iter(sorted({3, 12, 30, 50, *([args.runtime + 10] if args.runtime else [])}))
        capture_at = next(captures, None)
        while time.monotonic() < started + args.runtime + RECOVERY_GRACE_SECONDS:
            elapsed = time.monotonic() - started
            if capture_at is not None and elapsed >= capture_at:
                target(['sh', ROOT.parent / 'scripts/deck-camera.sh', out / f'screen-{capture_at}s.jpg'],
                       stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=10)
                print(f'Captured at {capture_at}s', flush=True)
                capture_at = next(captures, None)
            ports = [(p.device, p.description) for p in list_ports.comports() if p.vid == 0x1209]
            if elapsed > 5 and any(name == args.port and installed_proxy(desc) for name, desc in ports):
                # Claim the gate at once, or the installed stage 1 boots DROSSBOOT within CLAIM_MS.
                try:
                    claim_proxy(source / 'proxyclient', args.port)
                    metadata['claimed'] = True
                except Exception as error:
                    metadata['claim_error'] = str(error)
                metadata.update(recovered=True, recovery_seconds=time.monotonic() - started, recovered_ports=ports)
                if metadata['recovery_seconds'] < args.runtime:
                    raise RuntimeError('The desktop reset before the requested session lifetime')
                if args.power_off:
                    raise RuntimeError(f'Installed m1n1 returned after {metadata["recovery_seconds"]:.1f}s: the machine did not stay off')
                print(f'Installed m1n1 returned after {metadata["recovery_seconds"]:.1f}s', flush=True)
                break
            time.sleep(0.2)
        if args.power_off and not metadata['recovered']:
            metadata['stayed_off_seconds'] = time.monotonic() - started - args.runtime
            print(f'Stayed off for {metadata["stayed_off_seconds"]:.0f}s after the session; press the power button to start hallow', flush=True)
            # Someone has to press the power button; allow 20 minutes for it.
            while time.monotonic() < started + args.runtime + RECOVERY_GRACE_SECONDS + 1200:
                ports = [(p.device, p.description) for p in list_ports.comports() if p.vid == 0x1209]
                if any(name == args.port and installed_proxy(desc) for name, desc in ports):
                    try:
                        claim_proxy(source / 'proxyclient', args.port)
                    except Exception as error:
                        metadata['claim_error'] = str(error)
                    metadata.update(recovered=True, power_on_seconds=time.monotonic() - started, recovered_ports=ports)
                    print(f'Installed m1n1 returned after the power button, {metadata["power_on_seconds"]:.0f}s', flush=True)
                    break
                time.sleep(0.2)
        if not metadata['recovered']: raise RuntimeError('Installed m1n1 did not return within the observation window')
    finally:
        (out / 'run.json').write_text(json.dumps(metadata, indent=2) + '\n')


if __name__ == '__main__':
    main()
