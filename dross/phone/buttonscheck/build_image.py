#!/usr/bin/env python3
"""Build the polled keys and slider boot image (unattended or attended) and record every linked source; no phone commands.

The image arms the finite probe watchdog, publishes the PON and GPIO5/6 PMIC read grants and four TLMM pin pages
as read-only mappings, and runs phone-buttonscheck once (modes irq-* also arm the key interrupts; led and vibra run
phone-indicatorcheck with the LED or motor control profile). unattended: one 3 s wait with no press. keys: a person presses
volume down, volume up and power (each under 2 s, up to 15 s per prompt). slider: the person moves the slider top,
middle, bottom (15 s per prompt). Waits step the kernel's KeyWait guard, which may pet the watchdog for 60 s from
arming. The console is held, then the phone reboots to Android. No PMIC or pin write exists. Inputs are the board
DTBs read from results/; outputs go to --out under target/. The record is the linked-source proof: it passes only
if every file the build read was known before the build and unchanged after it.
"""
import argparse
import hashlib
import json
import os
import shlex
import shutil
import subprocess
import time
from pathlib import Path

p = argparse.ArgumentParser(description=__doc__)
p.add_argument('--stock', type=Path, required=True, help='stock appended DTB')
p.add_argument('--mainline', type=Path, required=True, help='mainline enchilada DTB')
p.add_argument('--out', type=Path, required=True)
p.add_argument('--record', type=Path, required=True)
MODES = {'unattended': 'buttonscheck', 'keys': 'buttonscheck', 'slider': 'buttonscheck', 'irq-quiet': 'buttonscheck',
         'irq-keys': 'buttonscheck', 'irq-slider': 'buttonscheck', 'led': 'indicatorcheck', 'vibra': 'indicatorcheck'}
p.add_argument('--mode', choices=sorted(MODES), required=True)
p.add_argument('--hold-ms', type=int, default=5000, help='console hold before the reboot')
a = p.parse_args()
root = Path(__file__).resolve().parents[3]
out, record = a.out.resolve(), a.record.resolve()
if out.exists() or record.exists():
    raise SystemExit('Fresh --out and --record required; never replace an artifact that was booted')
if not 1000 <= a.hold_ms <= 8000:
    raise SystemExit('--hold-ms must keep the whole boot well inside the 15 s bark')
PROGRAM = MODES[a.mode]
sha = lambda f: hashlib.sha256(f.read_bytes()).hexdigest()


def describe(f):
    try:
        name = str(f.relative_to(root))
    except ValueError:
        name = str(f)
    return {'path': name, 'bytes': f.stat().st_size, 'sha256': sha(f)}


def deps(base):
    rows = set()
    for d in base.rglob('*.d'):
        for line in d.read_text().replace('\\\n', '').splitlines():
            if ': ' not in line or line.startswith('#'):
                continue
            for token in shlex.split(line.split(': ', 1)[1]):
                f = Path(token)
                f = f if f.is_absolute() else root / 'dross' / f
                if f.is_file():
                    rows.add(f.resolve())
    return rows


# crates.io sources are pinned by the Cargo.lock checksums recorded under metadata.
registry = Path(os.environ.get('CARGO_HOME', Path.home() / '.cargo')).resolve() / 'registry'


def source(f):
    return not (any(f.is_relative_to(root / b) for b in ['target', 'dross/target', 'driver/target'])
                or f.is_relative_to(registry) or f.is_relative_to(out))


possible = set()
for base in [root / 'dross', root / 'driver']:
    for directory, ds, names in os.walk(base):
        ds[:] = [d for d in ds if d not in ['target', '.git', 'vendor', 'node_modules']]
        for name in names:
            f = Path(directory) / name
            if f.suffix in ['.rs', '.S', '.s', '.ld', '.toml', '.lock', '.py', '.c', '.h', '.json', '.txt']:
                possible.add(f.resolve())
metadata = set()
for f in possible:
    for parent in f.parents:
        if (parent / 'Cargo.toml').is_file():
            metadata.add((parent / 'Cargo.toml').resolve())
            break
for f in [root / 'dross/Cargo.lock', root / 'driver/Cargo.lock', root / f'dross/phone/{PROGRAM}/Cargo.lock',
          root / 'driver/qcom-spmi/Cargo.lock', root / 'dross/.cargo/config.toml', root / '.cargo/config.toml',
          Path.home() / '.cargo/config.toml']:
    if f.is_file():
        metadata.add(f.resolve())
metadata.update(root / n for n in ['dross/phone/build_enchilada.py', 'dross/phone/enchilada_dtb.py', 'dross/phone/fdt.py',
                                   'dross/phone/mkboot.py', 'dross/phone/abl_sim.py', 'dross/aarch64/image.py',
                                   'dross/rv64/module.py', 'dross/rv64/pack.py'])
metadata.add(Path(__file__).resolve())
possible.update(metadata)
before = {f: describe(f) for f in possible}
inputs = {'stock': a.stock.resolve(), 'mainline': a.mainline.resolve()}
input_before = {k: describe(f) for k, f in inputs.items()}
out.mkdir(parents=True)
shutil.copyfile(inputs['stock'], out / 'stock-input.dtb')
shutil.copyfile(inputs['mainline'], out / 'mainline-input.dtb')
if PROGRAM == 'buttonscheck':
    grants = ['resource/qcom-pmic-pon-read', 'resource/qcom-pmic-keys-read'] + [f'hardware/qcom-tlmm-gpio{n}' for n in [24, 52, 124, 126]]
    if a.mode.startswith('irq-'):
        grants += ['resource/qcom-keys-irq-control', 'resource/qcom-spmi-irq', 'resource/qcom-tlmm-irq']
elif a.mode == 'led':
    grants = ['resource/qcom-led-control', 'resource/qcom-pmic-lpg-read', 'resource/qcom-pmic-triled-read']
else:
    grants = ['resource/qcom-vibra-control', 'resource/qcom-pmic-haptics-read']
args = [f'%mode={a.mode}'] + [f'@{g}={g}' for g in grants]
# The checker always exits 0 after its verdict line. init holds the console, then reboots to Android; the
# probe watchdog (bark 15 s, bite 18 s) resets the phone if anything stalls before that.
(out / 'input.conf').write_text(f'check-timeout {55000 if a.mode in ("keys", "slider", "irq-keys", "irq-slider") else 12000}\nnative-check phone-{PROGRAM} 0 ' + ' '.join(args) + f'\nsleep {a.hold_ms}\nreboot\n')
env = dict(os.environ, CARGO_NET_OFFLINE='true')
commands = []
began = time.time_ns()
with (out / 'build.log').open('w') as log:
    def run(cmd, cwd, **extra):
        commands.append({'cwd': str(cwd.relative_to(root)), 'command': cmd})
        subprocess.run(cmd, cwd=cwd, env=dict(env, **extra), stdout=log, stderr=subprocess.STDOUT, check=True)
    run(['cargo', 'build', '--offline', '--locked', '--release', '--manifest-path', f'phone/{PROGRAM}/Cargo.toml',
         '--target', 'aarch64-unknown-none', '--target-dir', str(out / 'cargo-checker')], root / 'dross')
    run(['python3', 'rv64/module.py', str(out / f'cargo-checker/aarch64-unknown-none/release/phone-{PROGRAM}'),
         str(out / f'phone-{PROGRAM}.elf')], root / 'dross')
    run(['python3', 'phone/build_enchilada.py', '--stock-dtb', str(out / 'stock-input.dtb'),
         '--mainline-dtb', str(out / 'mainline-input.dtb'), '--out', str(out), '--config', str(out / 'input.conf'),
         '--module', f'phone-{PROGRAM}=' + str(out / f'phone-{PROGRAM}.elf'), '--probe-watchdog'],
        root / 'dross', CARGO_TARGET_DIR=str(out / 'cargo'))
shutil.copyfile(out / 'cargo/aarch64-unknown-none-softfloat/release/dross', out / 'kernel.elf')
graphs, unknown, changed = {}, [], []
for label, base in [('kernel', out / 'cargo/aarch64-unknown-none-softfloat'), ('init', out / 'cargo/aarch64-unknown-none'),
                    ('build', out / 'cargo/release'), ('checker', out / 'cargo-checker/aarch64-unknown-none')]:
    rows = []
    for f in sorted(deps(base)):
        if not source(f):
            continue
        row = describe(f)
        rows.append(row)
        if f not in before:
            unknown.append(row)
        elif row != before[f]:
            changed.append(row)
    graphs[label] = rows
for f in metadata:
    if describe(f) != before[f]:
        changed.append(describe(f))
for k, f in inputs.items():
    if describe(f) != input_before[k]:
        changed.append(describe(f))
names = ['kernel.elf', 'dross.Image', 'init.elf', 'dross-enchilada.dtb', f'phone-{PROGRAM}.elf', 'input.conf',
         'init.conf', 'native.bundle', 'dross-enchilada.img', 'build.log']
artifacts = {n: describe(out / n) for n in names}
git = lambda *c: subprocess.check_output(['git', *c], cwd=root, text=True).strip()
x = {
    'pass_all_linked_inputs_unchanged': not (unknown or changed),
    'time_started_ns': began, 'time_finished_ns': time.time_ns(),
    'base_commit': git('rev-parse', 'HEAD'), 'worktree_clean': git('status', '--porcelain') == '',
    'commands': commands, 'toolchain': subprocess.check_output(['rustc', '-vV'], text=True),
    'graphs': graphs, 'metadata': [before[f] for f in sorted(metadata)], 'inputs': input_before,
    'artifacts': artifacts, 'unknown_source_inputs': unknown, 'changed_source_inputs': changed,
    'config': (out / 'input.conf').read_text(),
    'mode': a.mode, 'program': PROGRAM,
    'scope': 'Polled power key (PON 0x0810), PM8998 GPIO5/6 level reads and four TLMM pin pages read-only; KeyWait '
             'guard steps; PON reset configuration read before and after. No PMIC write channel mapped, no TLMM '
             'write, no interrupt. Reboots to Android.',
}
record.parent.mkdir(parents=True, exist_ok=True)
record.write_text(json.dumps(x, indent=1) + '\n')
print(json.dumps({'record': str(record), 'pass': x['pass_all_linked_inputs_unchanged'],
                  'graphs': {k: len(v) for k, v in graphs.items()}, 'unknown': len(unknown), 'changed': len(changed),
                  'image': artifacts['dross-enchilada.img']}, indent=1))
if unknown or changed:
    raise SystemExit('Linked source proof refused; do not boot this image')
