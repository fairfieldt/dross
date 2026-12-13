#!/usr/bin/env python3
"""The pixel loops' and frames' cost at 32 and 16 bits, scalar and MMX (desktop/native/src/bin/oscar-pixel-cost.rs),
as a kit (vaio/pixels16/pixel-cost.conf).

  pixel_cost.py build             the kit: target/i586/pixel-cost.{kernel,bundle}
  pixel_cost.py vm [--host HOST]  the same kit under KVM on HOST (voyage.tdf.sh) in QEMU's Pentium (with MMX) and ATI
                                  RV100; the log and tables go to ~/dev/dross/results/vaio-pixels16-SHA-pixel-cost-vm/
  pixel_cost.py parse LOG --out DIR   the tables from any log with pixel-cost: lines (the machine's, from xp.py)

On the machine (nobody needs to be there; the camera reads the summary off the console):
  python3 vaio/pixels16/pixel_cost.py build
  python3 vaio/xp.py boot target/i586/pixel-cost.kernel target/i586/pixel-cost.bundle --args end-hold=120 --watchdog-minutes 5
  python3 vaio/screen.py snap

Builds on this Mac (i586/build.sh); never runs QEMU here."""
import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import sys

DROSS = Path(__file__).resolve().parents[2]
RESULTS = Path.home() / 'dev/dross/results'
REMOTE = '/storage/scratch/vaio-pixels16/kits'
FIELD = re.compile(r'(\w+)=(\S+)')


def sha():
    return subprocess.run(['git', 'rev-parse', '--short=12', 'HEAD'], cwd=DROSS, capture_output=True, text=True,
                          check=True).stdout.strip()


def dirty():
    return bool(subprocess.run(['git', 'status', '--porcelain', '--untracked-files=no'], cwd=DROSS,
                               capture_output=True, text=True).stdout.strip())


def build():
    environment = dict(os.environ, FEATURES='oscar-desktop-native/native')
    subprocess.run(['sh', 'i586/build.sh', 'bundle', 'pixel-cost', 'vaio/pixels16/pixel-cost.conf', 'pcid',
                    'oscar-desktop-native=oscar-pixel-cost', 'service-check=log-pages'], cwd=DROSS, env=environment, check=True)
    subprocess.run([sys.executable, '-B', 'i586/check-instructions.py',
                    'target/i586-unknown-none/release/oscar-pixel-cost'], cwd=DROSS, check=True)


def parse(text):
    rows = []
    for line in text.splitlines():
        if 'pixel-cost: kind=' in line:
            row = dict(FIELD.findall(line[line.index('pixel-cost: '):]))
            rows.append({k: (int(v) if v.isdigit() else v) for k, v in row.items()})
    start = text.find('pixel-cost, median ms')
    summary = text[start:text.find('pixel-cost: finished', start)].strip().splitlines() if start >= 0 else []
    engines = re.search(r'pixel-cost: engines (.*)', text)
    return {'engines': engines[1].strip() if engines else None, 'finished': 'pixel-cost: finished' in text,
            'rows': rows, 'summary': [kept for line in summary if (kept := line.split('oscar-pixel-cost:', 1)[-1].strip())]}


def markdown(result, title):
    ms = lambda ns: f'{ns / 1e6:.3f}' if isinstance(ns, int) else '?'
    out = [f'# {title}', '', f"Engines: {result['engines']}. Medians in ms after the first round.", '',
           '## Loops', '', '| target | loop | engine | damage | rounds | cold | min | median | MB/s |',
           '|---|---|---|---|---:|---:|---:|---:|---:|']
    for r in (r for r in result['rows'] if r['kind'] == 'loop'):
        out.append(f"| {r['target']} | {r['loop']} | {r['engine']} | {r['shape']} {r['w']}x{r['h']} | {r['rounds']} | "
                   f"{ms(r['cold_ns'])} | {ms(r['min_ns'])} | {ms(r['median_ns'])} | {r['mb_per_s']} |")
    out += ['', '## Frames', '', '| target | composed | display | engine | damage | rounds | receive | compose | copy | '
            'total | cold | screen + window held |', '|---|---:|---:|---|---|---:|---:|---:|---:|---:|---:|---:|']
    for r in (r for r in result['rows'] if r['kind'] == 'frame'):
        out.append(f"| {r['target']} | {r['bits']} | {r['display']} | {r['engine']} | {r['shape']} | {r['rounds']} | "
                   f"{ms(r['receive_ns'])} | {ms(r['compose_ns'])} | {ms(r['copy_ns'])} | {ms(r['total_ns'])} | "
                   f"{ms(r['cold_ns'])} | {r['held_bytes'] / 1048576:.2f} MiB |")
    return '\n'.join(out) + '\n'


def write(result, out, title, extra):
    out.mkdir(parents=True, exist_ok=True)
    (out / 'pixel-cost.json').write_text(json.dumps({**extra, **result}, indent=2) + '\n')
    (out / 'pixel-cost.md').write_text(markdown(result, title))
    print(markdown(result, title))
    print('\n'.join(result['summary']))
    print(f'results: {out}')


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = p.add_subparsers(dest='command', required=True)
    sub.add_parser('build')
    vm = sub.add_parser('vm')
    vm.add_argument('--host', default='voyage.tdf.sh')
    vm.add_argument('--cpu', default='pentium', help="QEMU's CPU (its pentium has MMX in CPUID, as the TM5800 has)")
    vm.add_argument('--out', type=Path)
    pa = sub.add_parser('parse')
    pa.add_argument('log', type=Path)
    pa.add_argument('--out', type=Path, required=True)
    a = p.parse_args()
    if a.command == 'build':
        build()
        print('kit: target/i586/pixel-cost.kernel target/i586/pixel-cost.bundle')
    elif a.command == 'vm':
        source = sha() + ('-dirty' if dirty() else '')
        out = a.out or RESULTS / f'vaio-pixels16-{source}-pixel-cost-vm'
        if out.exists():
            raise SystemExit(f'{out} exists: logs are kept; give --out')
        build()
        out.mkdir(parents=True)
        log = out / 'serial.log'
        status = subprocess.run(['sh', 'i586/run-remote.sh', a.host, REMOTE, 'pixel-cost', str(log), '-vga', 'none',
                                 '-device', 'ati-vga,model=rv100'], cwd=DROSS,
                                env=dict(os.environ, TIMEOUT='900', CPU=a.cpu)).returncode
        result = parse(log.read_text(errors='replace'))
        write(result, out, f'Pixel cost on vaio-vm ({source})',
              {'source': source, 'host': a.host, 'qemu': f'pc, KVM, {a.cpu}, 112 MB, ati-vga rv100, -display none',
               'run_status': status})
        if status or not result['finished']:
            raise SystemExit(f'pixel-cost: the run failed (status {status}); see {log}')
    else:
        write(parse(a.log.read_text(errors='replace')), a.out, f'Pixel cost ({a.log.name})', {'log': str(a.log)})


if __name__ == '__main__':
    main()
