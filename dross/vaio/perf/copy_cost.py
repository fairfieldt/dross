#!/usr/bin/env python3
"""The damage copy's cost (desktop/native/src/bin/oscar-copy-cost.rs): windowd's present_damage into video memory for
a whole screen, one text line, one row and one cell, as a kit.

  copy_cost.py build             the machine's kit: target/i586/copy-cost.{kernel,bundle} (vaio/perf/copy-cost.conf)
  copy_cost.py vm [--host HOST]  vaio-vm's kit (copy-cost-vm.conf: radeond's 1280x600 surface on QEMU's RV100), run
                                 under KVM on HOST (voyage.tdf.sh); the results go to
                                 ~/dev/dross/results/vaio-perf-SHA-copy-cost-vm/ (serial.log, copy-cost.json, .md)
  copy_cost.py parse LOG --out DIR   the same tables from any log with copy-cost: lines

The machine's run is in vaio/perf/README.md. Builds on this Mac (i586/build.sh); never runs QEMU here."""
import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import sys

DROSS = Path(__file__).resolve().parents[2]
RESULTS = Path.home() / 'dev/dross/results'
REMOTE = '/storage/scratch/vaio-perf/kits'
FIELD = re.compile(r'(\w+)=(\S+)')
I586 = ['-Zjson-target-spec', '-Zbuild-std=core,alloc,compiler_builtins', '-Zbuild-std-features=compiler-builtins-mem',
        '--target', str(DROSS / 'i586/i586-unknown-none.json')]


def sha():
    return subprocess.run(['git', 'rev-parse', '--short=12', 'HEAD'], cwd=DROSS, capture_output=True, text=True,
                          check=True).stdout.strip()


def dirty():
    return bool(subprocess.run(['git', 'status', '--porcelain', '--untracked-files=no'], cwd=DROSS,
                               capture_output=True, text=True).stdout.strip())


def build(name, conf, *packages):
    """oscar-copy-cost from the desktop's workspace, then i586/build.sh's bundle with it and `packages`."""
    environment = dict(os.environ, RUSTC_BOOTSTRAP='1', CC_i586_unknown_none=str(DROSS / 'desktop/tools/cc-native-i586'),
                       AR_i586_unknown_none=str(DROSS / 'desktop/tools/ar-native'))
    subprocess.run(['cargo', 'build', '--locked', '--release', '--manifest-path', 'desktop/Cargo.toml', *I586,
                    '-p', 'oscar-desktop-native', '--features', 'native', '--bin', 'oscar-copy-cost'],
                   cwd=DROSS, env=environment, check=True)
    module = DROSS / 'target/i586/modules/oscar-copy-cost'
    module.parent.mkdir(parents=True, exist_ok=True)
    subprocess.run([sys.executable, 'rv64/module.py', 'desktop/target/i586-unknown-none/release/oscar-copy-cost',
                    str(module)], cwd=DROSS, check=True)
    subprocess.run(['sh', 'i586/build.sh', 'bundle', name, conf, *packages, f'oscar-copy-cost={module}'], cwd=DROSS,
                   check=True)


def parse(text):
    rows = []
    for line in text.splitlines():
        if 'copy-cost: target=' not in line:
            continue
        row = dict(FIELD.findall(line[line.index('copy-cost: '):]))
        rows.append({k: (int(v) if v.isdigit() else v) for k, v in row.items()})
    targets = {m.group(1): {'width': int(m.group(2)), 'height': int(m.group(3)), 'stride': int(m.group(4))}
               for m in re.finditer(r'copy-cost: (\w+) (\d+)x(\d+) stride (\d+) px', text)}
    trace = re.search(r'copy-cost: trace mark_ns=(\d+) clock_call_ns=(\d+)', text)
    return {'targets': targets, 'finished': 'copy-cost: finished' in text, 'rows': rows,
            'trace_mark_ns': int(trace.group(1)) if trace else None, 'clock_call_ns': int(trace.group(2)) if trace else None}


def markdown(result, title):
    geometry = ', '.join(f"{name} {t['width']}x{t['height']}" for name, t in result['targets'].items())
    out = [f'# {title}', '', f"Targets: {geometry}. Times in ms: the median of the rounds after the first (cold: the "
           'first round); MB/s from the median. vaio/perf/README.md says what each target is.', '',
           '| target | method | damage | pixels | rounds | cold ms | min ms | median ms | max ms | ns/pixel | MB/s |',
           '|---|---|---|---:|---:|---:|---:|---:|---:|---:|---:|']
    ms = lambda ns: f'{ns / 1e6:.3f}' if isinstance(ns, int) else '?'
    for r in result['rows']:
        if r.get('method') == 'present':
            out.append(f"| scanout | PRESENT round trip | | | | {ms(r['cold_ns'])} | {ms(r['min_ns'])} | "
                       f"{ms(r['median_ns'])} | {ms(r['max_ns'])} | | |")
            continue
        out.append(f"| {r['target']} | {r['method']} | {r['shape']} {r['w']}x{r['h']} | {r['pixels']} | {r['rounds']} | "
                   f"{ms(r['cold_ns'])} | {ms(r['min_ns'])} | {ms(r['median_ns'])} | {ms(r['max_ns'])} | "
                   f"{r['ps_per_pixel'] / 1000:.2f} | {r['mb_per_s']} |")
    if result.get('trace_mark_ns') is not None:
        out += ['', f"A trace mark: {result['trace_mark_ns']} ns; a clock system call: {result['clock_call_ns']} ns "
                '(the median batch of 64).']
    return '\n'.join(out) + '\n'


def write(result, out, title, extra):
    out.mkdir(parents=True, exist_ok=True)
    (out / 'copy-cost.json').write_text(json.dumps({**extra, **result}, indent=2) + '\n')
    (out / 'copy-cost.md').write_text(markdown(result, title))
    print(markdown(result, title))
    print(f'results: {out}')


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = p.add_subparsers(dest='command', required=True)
    sub.add_parser('build')
    vm = sub.add_parser('vm')
    vm.add_argument('--host', default='voyage.tdf.sh')
    vm.add_argument('--out', type=Path)
    pa = sub.add_parser('parse')
    pa.add_argument('log', type=Path)
    pa.add_argument('--out', type=Path, required=True)
    a = p.parse_args()
    if a.command == 'build':
        build('copy-cost', 'vaio/perf/copy-cost.conf', 'pcid')
        print('kit: target/i586/copy-cost.kernel target/i586/copy-cost.bundle (vaio/perf/README.md)')
    elif a.command == 'vm':
        source = sha() + ('-dirty' if dirty() else '')
        out = a.out or RESULTS / f'vaio-perf-{source}-copy-cost-vm'
        if out.exists():
            raise SystemExit(f'{out} exists: logs are kept; give --out')
        build('copy-cost-vm', 'vaio/perf/copy-cost-vm.conf', 'pcid', 'radeond')
        out.mkdir(parents=True)
        log = out / 'serial.log'
        # KVM on the host; the screen off (-display none), so QEMU keeps no dirty log of video memory.
        status = subprocess.run(['sh', 'i586/run-remote.sh', a.host, REMOTE, 'copy-cost-vm', str(log), '-vga', 'none',
                                 '-device', 'ati-vga,model=rv100'], cwd=DROSS, env=dict(os.environ, TIMEOUT='600')).returncode
        result = parse(log.read_text(errors='replace'))
        write(result, out, f'Damage copy cost on vaio-vm ({source})',
              {'source': source, 'host': a.host, 'qemu': 'pc, KVM, pentium, 112 MB, ati-vga rv100, -display none',
               'run_status': status})
        if status or not result['finished']:
            raise SystemExit(f'copy-cost: the run failed (status {status}); see {log}')
    else:
        write(parse(a.log.read_text(errors='replace')), a.out, f'Damage copy cost ({a.log.name})', {'log': str(a.log)})


if __name__ == '__main__':
    main()
