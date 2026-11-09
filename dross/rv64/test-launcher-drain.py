#!/usr/bin/env python3
"""Exercise rv-desktop shutdown with a live, launcher-owned window client on Voyage QEMU.

The fixture replaces only the launcher: its renderer must finish an acknowledged
frame after stop. --expect failed is the negative control for the old supervisor;
withheld proves a missing child acknowledgement prevents compositor teardown.
An archived desktop bundle supplies the Unix shell/PTY runtime; no other
checkout's target/ is consulted. All inputs and UART are retained in RESULTS.
"""
import argparse
import hashlib
import json
from pathlib import Path
import shlex
import struct
import subprocess
import tarfile
import threading
import time

import cohort
from pack import pack


def sha(path):
    with Path(path).open('rb') as stream:
        return hashlib.file_digest(stream, 'sha256').hexdigest()


def runtime(source, output):
    """Retain exact native support modules and only the shell's public root files."""
    with source.open('rb') as stream:
        header = stream.read(4096)
        if header[:8] != b'DROSSRV1':
            raise ValueError('expected archived RV64 module bundle')
        entries = {}
        for i in range(struct.unpack_from('<Q', header, 8)[0]):
            at = 16 + i * 80
            name = header[at:at + 64].split(b'\0')[0].decode()
            entries[name] = struct.unpack_from('<QQ', header, at + 64)
        modules = {}
        for name in ['unixd', 'unix-terminal-bridge', 'oscar-terminal']:
            offset, size = entries[name]
            stream.seek(offset)
            path = output / name
            path.write_bytes(stream.read(size))
            modules[name] = path
        stream.seek(entries['rootfs.tar'][0])
        root = output / 'rootfs.tar'
        with tarfile.open(fileobj=stream, mode='r|') as original, tarfile.open(root, 'w') as selected:
            for item in original:
                name = item.name.removeprefix('./').rstrip('/')
                if (item.isdir() and name in ['bin', 'lib', 'etc', 'dev', 'root', 'tmp', 'usr', 'usr/bin']
                        or name in ['bin/busybox', 'bin/sh', 'etc/profile'] or name.startswith('lib/')):
                    selected.addfile(item, original.extractfile(item) if item.isfile() else None)
        modules['rootfs.tar'] = root
        return modules


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('results', type=Path)
    parser.add_argument('--image', required=True, type=Path)
    parser.add_argument('--init', required=True, type=Path)
    parser.add_argument('--probe', required=True, type=Path)
    parser.add_argument('--runtime-bundle', required=True, type=Path)
    parser.add_argument('--source', required=True)
    parser.add_argument('--expect', choices=['clean', 'failed', 'withheld'], default='clean')
    args = parser.parse_args()
    out = args.results.resolve()
    out.mkdir(parents=True, exist_ok=False)
    modules = runtime(args.runtime_bundle.resolve(), out)
    for name, path in [('Image', args.image), ('init', args.init), ('oscar-launcher', args.probe)]:
        (out / name).write_bytes(path.read_bytes())
    modules.update(init=out / 'init', **{'oscar-launcher': out / 'oscar-launcher',
                   'oscar-draincheck': out / 'oscar-launcher'})
    for name in ['NotoSans-Regular.ttf', 'NotoSansMono-Regular.ttf']:
        path = out / name
        path.write_bytes((cohort.ROOT / 'desktop/fonts' / name).read_bytes())
        modules[name] = path
    marker = out / 'seat-test'
    marker.write_text('Serial seat lifecycle regression.\n')
    modules['seat-test'] = marker
    if args.expect == 'withheld':
        modules['oscar-draincheck-withhold'] = marker
    bundle = out / 'modules'
    pack(bundle, list(modules.items()))
    scratch = f'/storage/work/rv64-cohort/launcher-drain-{time.time_ns()}'
    command = cohort.prepared_qemu_command(f'{scratch}/Image', f'{scratch}/modules')
    manifest = {'source': args.source, 'expect': args.expect, 'runtime_archive': str(args.runtime_bundle),
                'runtime_archive_sha256': sha(args.runtime_bundle), 'qemu': command,
                'inputs': {path.name: sha(path) for path in [out / 'Image', *dict.fromkeys(modules.values()), bundle]}}
    (out / 'inputs.json').write_text(json.dumps(manifest, indent=2) + '\n')
    subprocess.run(['ssh', cohort.PEER_HOST, f'mkdir -p {scratch}'], check=True)
    text = []
    child = None
    try:
        subprocess.run(['rsync', '-a', str(out / 'Image'), str(bundle), f'{cohort.PEER_HOST}:{scratch}/'], check=True)
        remote = 'exec timeout 240 nice ' + shlex.join(command)
        child = subprocess.Popen(['ssh', '-T', cohort.PEER_HOST, remote], stdin=subprocess.PIPE,
                                 stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
        with (out / 'uart.log').open('wb') as log:
            def reader():
                for line in iter(child.stdout.readline, b''):
                    log.write(line)
                    log.flush()
                    text.append(line.decode(errors='replace'))
            thread = threading.Thread(target=reader)
            thread.start()
            until = time.monotonic() + 180
            while time.monotonic() < until:
                seen = ''.join(text)
                if 'native terminal ready; serial input enabled' in seen and 'draincheck: owned renderer active' in seen:
                    break
                if child.poll() is not None:
                    raise RuntimeError('QEMU ended before live renderer')
                time.sleep(0.1)
            else:
                raise RuntimeError('live renderer startup deadline')
            child.stdin.write(b'\x04')
            child.stdin.flush()
            child.wait(timeout=45)
            thread.join(timeout=5)
        seen = ''.join(text)
        checks = {'source': f'rv-desktop: build {args.source}' in seen,
                  'no_panic': 'panic:' not in seen and 'panic on cpu' not in seen,
                  'live_renderer': 'draincheck: owned renderer active' in seen}
        if args.expect == 'clean':
            checks.update(final_frame='renderer final frame acknowledged PASS' in seen,
                          renderer_exit='owned renderer reaped Ok(0)' in seen,
                          launcher_ack='owned renderer drained ACK0' in seen,
                          compositor='compositor ended Ok(0)' in seen,
                          terminal='terminal ended Ok(0)' in seen,
                          pty='PTY bridge ended Ok(0)' in seen,
                          reclaimed='compositor, terminal and surface reclamation PASS' in seen,
                          exit0='system: exit requested by init with code 0' in seen)
        else:
            checks.update(no_ack='owned renderer drained ACK0' not in seen,
                          exit1='system: exit requested by init with code 1' in seen)
            if args.expect == 'failed':
                checks['reproduced'] = 'draincheck: FAILED PeerClosed' in seen
                checks['launcher_failed'] = 'ack Err(PeerClosed)' in seen
            else:
                checks['refused'] = 'retaining owner without shutdown ACK' in seen
                checks['kept_compositor'] = 'rv-desktop: compositor ended' not in seen
                checks['withheld'] = 'renderer close withheld' in seen
        result = {'passed': all(checks.values()), 'checks': checks, 'ssh_exit': child.returncode}
        (out / 'result.json').write_text(json.dumps(result, indent=2) + '\n')
        print(json.dumps(result, indent=2), flush=True)
        return 0 if result['passed'] else 1
    finally:
        if child is not None and child.poll() is None:
            child.terminate()
            child.wait(timeout=10)
        # Only this invocation's process and copies; retained local inputs/logs
        # make the temporary remote run directory entirely reproducible.
        cleanup = (f"pkill -f '[q]emu-system-riscv64.*{scratch}/Image' || true; "
                   f'rm -f {scratch}/Image {scratch}/modules; rmdir {scratch}')
        subprocess.run(['ssh', cohort.PEER_HOST, cleanup], check=True)


if __name__ == '__main__':
    raise SystemExit(main())
