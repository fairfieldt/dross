#!/usr/bin/env python3
"""Observe a bounded Hallow run with timed SSH stage markers and client traces."""
import argparse
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import re
import secrets
import subprocess
import sys
import threading
import time

import hallow_host
from held_observation import admit as admit_observed, receipts as held_receipts
from observed_reset_qualification import admit as admit_observed_reset
from urgent_low_qualification import admit as admit_urgent

ROOT = Path(__file__).resolve().parents[2]
CHECKOUT = ROOT.parent


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--ticket', type=int, required=True)
    parser.add_argument('--inputs', type=Path, required=True)
    parser.add_argument('--out', type=Path, required=True)
    parser.add_argument('--runtime', type=int, default=0)
    parser.add_argument('--no-camera', action='store_true', help='Skip host camera captures.')
    parser.add_argument('--smc-session', action='store_true',
                        help='The session ends at --runtime with an SMC restart: capture only before then.')
    parser.add_argument('--urgent-low-qualification', type=Path, help='exact private LOW/control manifest')
    parser.add_argument('--urgent-low-elf', type=Path, help='ELF bound to this LOW/control Image')
    parser.add_argument('--agx-held-observation',type=Path,help='exact held-only observation manifest')
    parser.add_argument('--agx-observed-reset',type=Path,help='exact inhibited observed reset/control manifest')
    args = parser.parse_args()
    inputs, out = args.inputs.resolve(), args.out.resolve()
    if not inputs.is_relative_to(CHECKOUT / 'target') or not all(
        (inputs / name).is_file() for name in ['kernel.Image', 'desktop.bundle', 'init.conf']
    ):
        parser.error('--inputs must contain prepared images under this checkout target/')
    if out.exists() or 'results' not in out.parts or 'target' in out.parts:
        parser.error('--out must be a new persistent results directory')
    if not 0 <= args.runtime <= 86400:
        parser.error('--runtime must be between 0 and 86400 seconds')
    if args.smc_session and args.runtime < 14:
        parser.error('--smc-session needs --runtime of at least 14 seconds')
    try:
        if sum(bool(v)for v in [args.urgent_low_qualification,args.agx_held_observation,args.agx_observed_reset])>1:raise ValueError('Observation and Low qualification cannot combine')
        urgent = admit_urgent(inputs / 'kernel.Image', inputs / 'desktop.bundle', args.urgent_low_qualification, args.urgent_low_elf, args.runtime)
        observed_reset=admit_observed_reset(inputs/'kernel.Image',inputs/'desktop.bundle',args.agx_observed_reset,args.runtime)
        observation=admit_observed(inputs/'kernel.Image',inputs/'desktop.bundle',args.agx_held_observation,args.runtime)
    except (ValueError, KeyError, OSError, UnicodeError, TypeError) as error:
        parser.error(str(error))
    observer_path = Path(__file__).with_name('network-progress.py')
    run_path = Path(__file__).with_name('run.py')
    transport_path = Path(__file__).with_name('kmsg_transport.py')
    sha = lambda path: hashlib.sha256(path.read_bytes()).hexdigest()
    loaded_sources = {str(p.resolve()): sha(p) for p in [Path(__file__), observer_path, transport_path, run_path, Path(__file__).with_name('held_observation.py'),Path(__file__).with_name('observed_reset_qualification.py')]}
    packet_before = {str(inputs / name): sha(inputs / name)
                     for name in ['kernel.Image', 'desktop.bundle', 'init.conf']}
    spec = importlib.util.spec_from_file_location('network_progress', observer_path)
    observer = importlib.util.module_from_spec(spec)
    sys.dont_write_bytecode = True
    sys.modules[spec.name] = observer
    spec.loader.exec_module(observer)
    spec = importlib.util.spec_from_file_location('kmsg_transport', transport_path)
    transport = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(transport)
    os.umask(0o077)
    out.mkdir(parents=True)
    tools = CHECKOUT / 'target/apple-m2'
    credentials = Path.home() / '.config/dross/apple-m2-20261110/aarch64'
    ticket = str(args.ticket)
    command = [
        'gpuq', '--on', 'hallow', 'run', ticket, '--',
        str(tools / 'venv/bin/python'), '-u', str(ROOT / 'aarch64/apple/run.py'),
        str(inputs / 'kernel.Image'), '--initrd', str(inputs / 'desktop.bundle'),
        '--tools', str(tools), '--ticket', ticket, '--runtime', str(args.runtime),
        '--port', '/dev/cu.usbmodemRP40JV9R5W1', '--out', str(out / 'hardware'),
    ]
    if args.agx_observed_reset:
        command += ['--agx-observed-reset',str(args.agx_observed_reset.resolve())]
    if args.agx_held_observation:
        command += ['--agx-held-observation',str(args.agx_held_observation.resolve())]
    if args.no_camera:
        command.append('--no-camera')
    if args.urgent_low_qualification:
        command += ['--urgent-low-qualification', str(args.urgent_low_qualification.resolve()),
                    '--urgent-low-elf', str(args.urgent_low_elf.resolve())]
    child = subprocess.Popen(command, cwd=CHECKOUT, stdout=subprocess.PIPE,
                             stderr=subprocess.STDOUT, text=True)
    failures = []
    held_captures = []

    def capture():
        try:
            armed = None
            while child.poll() is None:
                log = out / 'hardware/native.log'
                if log.exists():
                    match = re.search(r'host-monotonic=([0-9.]+)', log.read_text(errors='replace'))
                    if match:
                        armed = float(match[1])
                        break
                time.sleep(.1)
            if armed is None:
                failures.append('network evidence: watchdog marker not observed')
                return
            # Finish each eight-second observation before the 60s watchdog can
            # reset a runtime0 guest; a late reset cannot masquerade as a hang.
            offsets = {12, 24, 36, 48}
            if args.smc_session:
                # The guest restarts through the SMC at --runtime; m1n1 is back about 13 s later.
                offsets = {o for o in offsets if o + 2 <= args.runtime} | {args.runtime - 8}
            elif args.runtime:
                offsets.update([args.runtime, args.runtime + 30, args.runtime + 60])
            if args.runtime > 60:
                # The whole session's log, before a restart at its end can race the capture.
                offsets.add(args.runtime - 10)
            for index, offset in enumerate(sorted(offsets), 1):
                while child.poll() is None and time.monotonic() < armed + offset:
                    time.sleep(.1)
                if child.poll() is not None:
                    failures.append(f'network evidence {index}: guest exited before capture')
                    return
                nonce = secrets.token_hex(16)
                remote = transport.remote_script(nonce)
                # The packet's pinned wired address, or the router's name for hallow (hallow_host).
                target = hallow_host.names((inputs / 'init.conf').read_text())[0]
                ssh = [
                    'gpuq', '--on', 'hallow', 'run', ticket, '--', 'ssh', '-T', '-vvv',
                    '-o', 'BatchMode=yes', '-o', 'ConnectTimeout=6',
                    '-o', 'IdentitiesOnly=yes', '-o', 'IdentityAgent=none',
                    '-o', 'AddKeysToAgent=no',
                    '-o', 'ServerAliveInterval=2', '-o', 'ServerAliveCountMax=2',
                    '-o', 'StrictHostKeyChecking=yes', '-o', 'HostKeyAlias=hallow-m2-native',
                    '-o', 'UserKnownHostsFile=' + str(credentials / 'known_hosts'),
                    '-i', str(credentials / 'test-client'), 'root@' + target, remote,
                ]
                start = time.monotonic()
                result = transport.capture(observer, ssh, out / f'network-{index}', nonce)
                # Keep the raw SSH stderr compatibility path; chunk timing and
                # hashes refer to the identical retained network-N/stderr.bin.
                debug = Path(result['raw_streams']['stderr']['path']).read_bytes()
                (out / f'ssh-{index}.debug.log').write_bytes(debug)
                status = 'timeout' if result['timed_out'] else result['returncode']
                elapsed = time.monotonic() - start
                plain = Path(result['plain_log']['path']).read_bytes()
                log_path = out / (f'network-log-{index}.log' if result['passed']
                                  else f'network-log-{index}.partial.log')
                log_path.write_bytes(plain)
                record = {
                    'command': ssh, 'status': status, 'after_watchdog_seconds': start - armed,
                    'elapsed_seconds': elapsed, 'bytes': len(plain),
                    'remote_exec_started': result['decoded']['remote_exec_started'],
                    'kmsg_completed': result['decoded']['kmsg_completed'],
                    'capture_result': str(out / f'network-{index}/capture.json'),
                    'transport_passed': result['transport_passed'],
                    'capture_passed': result['passed'], 'raw_streams': result['raw_streams'],
                    'plain_log': dict(result['plain_log'], path=str(log_path)),
                    'capture_errors': result['errors'],
                    'timing': result['timing'],
                }
                if observation:
                    receipt=held_receipts(plain,result)
                    held_captures.append(receipt)
                    record['observed_held_receipts']=receipt
                if not result['passed']:
                    failures.append(f'network evidence {index}: incomplete or invalid capture')
                (out / f'network-log-{index}.json').write_text(json.dumps(record, indent=2) + '\n')
                print(f'Network evidence {index}: status={status} '
                      f'exec={record["remote_exec_started"]} '
                      f'kmsg={record["kmsg_completed"]} complete={result["passed"]} '
                      f'elapsed={elapsed:.3f}s', flush=True)
        except Exception as error:
            failures.append(repr(error))

    worker = threading.Thread(target=capture)
    worker.start()
    with (out / 'driver.log').open('w') as log:
        for line in child.stdout:
            print(line, end='', flush=True)
            log.write(line)
            log.flush()
    status = child.wait()
    worker.join()
    if observation and not any(v['passed']for v in held_captures):
        failures.append('observed held: no complete capture with matching commitment, AGX acknowledgement and ResetHeld')
    changed_sources = [p for p, digest in loaded_sources.items() if sha(Path(p)) != digest]
    changed_packet = [p for p, digest in packet_before.items() if sha(Path(p)) != digest]
    if changed_sources or changed_packet:
        failures.append('loaded source or packet changed during capture')
    (out / 'driver.json').write_text(json.dumps({
        'command': command, 'status': status, 'observer_errors': failures,
        'agx_observed_reset': observed_reset,
        'agx_held_observation': observation, 'observed_held_captures': held_captures,
        'source_sha256': hashlib.sha256(Path(__file__).read_bytes()).hexdigest(),
        'loaded_sources': loaded_sources, 'packet_before': packet_before,
        'changed_sources': changed_sources, 'changed_packet': changed_packet,
        'scope': 'Eight-second bounded gzip observations with raw transport and exact decoded logs; native acceptance and recovery are separate.',
    }, indent=2) + '\n')
    raise SystemExit(status if status else int(bool(failures)))


if __name__ == '__main__':
    main()
