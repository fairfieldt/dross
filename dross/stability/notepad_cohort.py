#!/usr/bin/env python3
"""Prepare a private VM-only Notepad cohort or summarize its bounded guest log. No VM/hardware control."""
import argparse
import hashlib
import json
from pathlib import Path
import re
import subprocess
import uuid

ROOT = Path(__file__).resolve().parents[2]
ROW = re.compile(r"notepadcheck: cycle=(\d+) phase=(warmup|measured) elapsed_us=(\d+) heap_before=(\d+) heap_after=(\d+) PASS")
DONE = "notepadcheck: model app save/open/readback PASS"


def summarize(text):
    text = "\n".join(line.removeprefix("oscar-notepadcheck: ") for line in text.splitlines())
    rows = []
    for line in text.splitlines():
        if "notepadcheck: cycle=" in line:
            match = ROW.fullmatch(line)
            if not match:
                raise ValueError("malformed cycle")
            cycle, phase, elapsed, before, after = match.groups()
            rows.append(dict(cycle=int(cycle), phase=phase, elapsed_us=int(elapsed), heap_before=int(before), heap_after=int(after)))
    if [r['cycle'] for r in rows] != list(range(8)) or text.splitlines().count(DONE) != 1:
        raise ValueError("missing, duplicated or out-of-order completion")
    if any(r['phase'] != ('warmup' if r['cycle'] < 2 else 'measured') for r in rows):
        raise ValueError("phase mismatch")
    if any(marker in text.lower() for marker in ('panic', ' fail', 'timeout', 'timed out')):
        raise ValueError("failure marker")
    if sum(r['elapsed_us'] for r in rows) > 120_000_000:
        raise ValueError('guest duration bound exceeded')
    measured = rows[2:]
    return {'scope': 'model Notepad UI and filesystem-service requests; synthetic input',
            'cycles': rows, 'measured_latency_us': [r['elapsed_us'] for r in measured],
            'post_drop_heap_delta_bytes': measured[-1]['heap_after'] - measured[0]['heap_after'],
            'interpretation': 'Descriptive only: warmup excluded; heap delta does not identify leaks, caches, or kernel/service growth.',
            'native_window_physical_input_reboot_persistence': 'unproved'}


def prepare(out, modules):
    out = out.resolve()
    if not out.is_relative_to(ROOT / 'target') or out.exists():
        raise ValueError('out must be a NEW directory in this checkout target/')
    expected = {'init', 'usbd', 'fsd', 'oscar-notepadcheck', 'NotoSans-Regular.ttf'}
    if set(modules) != expected:
        raise ValueError('exact VM module set required: ' + ', '.join(sorted(expected)))
    records = {}
    for name, path in modules.items():
        path = path.resolve()
        data = path.read_bytes()
        if name != 'NotoSans-Regular.ttf' and (data[:6] != b'\x7fELF\x02\x01' or int.from_bytes(data[18:20], 'little') != 62):
            raise ValueError('VM cohort requires x86_64 ELF: ' + name)
        records[name] = {'path': str(path), 'bytes': len(data), 'sha256': hashlib.sha256(data).hexdigest()}
    run_id = uuid.uuid4().hex
    config = f"""# Private generated VM image only; never installed or adapted to native without Root review.
check-timeout 120000
channel disk
channel files
native usbd @disk=block
native fsd @disk=block @files=files %writable=1 %files-root=/home %epoch=$boot-epoch
native-check oscar-notepadcheck 0 @files=files @module/NotoSans-Regular.ttf=file/NotoSans-Regular.ttf %fixture=generated-vm %run-id={run_id}
reboot
"""
    sources = [Path(__file__), ROOT/'dross/desktop/notepad/src/files.rs', ROOT/'dross/desktop/notepad/src/acceptance.rs', ROOT/'dross/desktop/notepad/src/bin/oscar-notepadcheck.rs', ROOT/'dross/desktop/notepad/src/lib.rs']
    manifest = {'kind': 'prepared-only', 'source': subprocess.check_output(['git', '-C', str(ROOT), 'rev-parse', 'HEAD'], text=True).strip(),
                'sources': {str(p.relative_to(ROOT)): hashlib.sha256(p.read_bytes()).hexdigest() for p in sources},
                'modules': records, 'init_sha256': hashlib.sha256(config.encode()).hexdigest(),
                'fixture_scope': '/home/notepadcheck-' + run_id, 'duration_limit_seconds': 120,
                'requires': 'New generated VM ext4 image with /home; use existing QEMU/stage-image machinery. Never attach a host device or existing user image.',
                'native_qualification': 'unproved; Root review required', 'hardware_access': False}
    out.mkdir(parents=True)
    (out/'init.conf').write_text(config)
    (out/'manifest.json').write_text(json.dumps(manifest, indent=2) + '\n')
    return manifest


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest='action', required=True)
    p = sub.add_parser('prepare')
    p.add_argument('--out', required=True, type=Path)
    p.add_argument('--module', action='append', default=[], metavar='NAME=PATH')
    p = sub.add_parser('summarize')
    p.add_argument('log', type=Path)
    args = parser.parse_args()
    if args.action == 'prepare':
        pairs = [s.split('=', 1) for s in args.module]
        modules = {name: Path(path) for name, path in pairs}
        if len(modules) != len(pairs):
            parser.error('duplicate module')
        result = prepare(args.out, modules)
    else:
        result = summarize(args.log.read_text())
    print(json.dumps(result, indent=2))


if __name__ == '__main__':
    main()
