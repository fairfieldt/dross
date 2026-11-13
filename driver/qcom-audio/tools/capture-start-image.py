#!/usr/bin/env python3
"""Build the ADSP start boot image and record every linked source; no phone commands.

The image powers the ADSP, runs PAS1 InitImage/MemSetup, loads the 13 OEM
segments, issues AuthAndReset, waits for the SMP2P ready bit, then attaches the
LPASS GLINK edge, opens apr_audio_svc and sends one read-only AVCS GET_STATE,
and reboots with the ADSP still running. It never calls the PAS1 shutdown (adsp-stop-2 did not
return). Inputs are the hash-pinned OEM files and the board DTBs, read from
results/ (see --firmware/inputs.json); outputs go to --out under target/.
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
p.add_argument('--firmware', type=Path, required=True, help='directory with adsp.mdt and adsp.b02..b13')
p.add_argument('--stock', type=Path, required=True, help='stock appended DTB')
p.add_argument('--mainline', type=Path, required=True, help='mainline enchilada DTB')
p.add_argument('--out', type=Path, required=True)
p.add_argument('--record', type=Path, required=True)
a = p.parse_args()
root = Path(__file__).resolve().parents[3]
out, record = a.out.resolve(), a.record.resolve()
if out.exists() or record.exists():
    raise SystemExit('Fresh --out and --record required; never replace an artifact that was booted')
sha = lambda f: hashlib.sha256(f.read_bytes()).hexdigest()
BUNDLE_SHA256 = '7bdac3117d3731425c817fe983371e06934218b16e6e73da475af196caf0cb1c'  # audio/adsp-load-oracle-1.json
MDT_SHA256 = 'cbb454a45ba52683b6b6e6d05276a244e561069c9d6044ea4ccc8c8c1106db0b'
# Each handset's exact adsp.mdt and the LOAD bundle the oracle builds from its parts: the OnePlus 6's, then the 6T's
# own 11.1.2.2 image (results/oneplus-6t/port-20261112/wifi-inputs/image/; bundle by examples/adsp_load.rs).
PINNED = {MDT_SHA256: BUNDLE_SHA256,
          '8073da8bd40e1031fef87bcd0adfb18f26c62472174d2086a516a2dccdffada2':
              'de36cd6e4d5723b79761d44c584bb22feceacab0e1e4c8bc0c4065bd23300572'}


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
            if f.suffix in ['.rs', '.S', '.s', '.ld', '.toml', '.lock', '.py', '.c', '.h', '.json', '.txt', '.conf']:
                possible.add(f.resolve())
metadata = set()
for f in possible:
    for parent in f.parents:
        if (parent / 'Cargo.toml').is_file():
            metadata.add((parent / 'Cargo.toml').resolve())
            break
for f in [root / 'dross/Cargo.lock', root / 'driver/Cargo.lock', root / 'dross/phone/adspstartcheck/Cargo.lock',
          root / 'dross/.cargo/config.toml', root / '.cargo/config.toml', Path.home() / '.cargo/config.toml']:
    if f.is_file():
        metadata.add(f.resolve())
metadata.update(root / n for n in ['dross/phone/build_enchilada.py', 'dross/phone/enchilada_dtb.py', 'dross/phone/fdt.py',
                                   'dross/phone/mkboot.py', 'dross/phone/abl_sim.py', 'dross/aarch64/image.py',
                                   'dross/rv64/module.py', 'dross/rv64/pack.py'])
metadata.add(Path(__file__).resolve())
possible.update(metadata)
before = {f: describe(f) for f in possible}
firmware = {n: (a.firmware / n).resolve() for n in ['adsp.mdt'] + [f'adsp.b{i:02}' for i in range(2, 14)]}
inputs = {'stock': a.stock.resolve(), 'mainline': a.mainline.resolve(), **firmware}
input_before = {k: describe(f) for k, f in inputs.items()}
if input_before['adsp.mdt']['sha256'] not in PINNED:
    raise SystemExit('adsp.mdt does not match a pinned OEM metadata')
bundle_sha256 = PINNED[input_before['adsp.mdt']['sha256']]
out.mkdir(parents=True)
shutil.copyfile(inputs['stock'], out / 'stock-input.dtb')
shutil.copyfile(inputs['mainline'], out / 'mainline-input.dtb')
shutil.copyfile(firmware['adsp.mdt'], out / 'adsp.mdt')
# init take_ends resolves @SOURCE=DESTINATION: module/adsp-mdt becomes the checker's `mdt`.
args = ['@resource/qcom-adsp-power=resource/qcom-adsp-power', '@resource/qcom-adsp-prepare=resource/qcom-adsp-prepare',
        '@resource/qcom-adsp-start=resource/qcom-adsp-start', '@module/adsp-mdt=mdt', '@module/adsp-loads=loads']
# The checker parks on failure and the watchdog resets the phone; on success the
# kernel has already watched the DSP for 0.5 s after ready and asked APR for
# the core state, so reboot soon.
(out / 'input.conf').write_text('check-timeout 25000\nnative-check phone-adsp-startcheck 0 ' + ' '.join(args) + '\nsleep 2000\nreboot\n')
env = dict(os.environ, CARGO_NET_OFFLINE='true')
commands = []
began = time.time_ns()
with (out / 'build.log').open('w') as log:
    def run(cmd, cwd, **extra):
        commands.append({'cwd': str(cwd.relative_to(root)), 'command': cmd})
        subprocess.run(cmd, cwd=cwd, env=dict(env, **extra), stdout=log, stderr=subprocess.STDOUT, check=True)
    run(['cargo', 'run', '--offline', '--locked', '--release', '-p', 'qcom-audio', '--example', 'adsp_load',
         '--target-dir', str(out / 'cargo-driver'), '--', str(a.firmware.resolve()), str(out)], root / 'driver')
    (out / 'rust-staged.bin').unlink()  # 26 MiB host staging copy; the oracle already compared it
    if sha(out / 'adsp-loads.bin') != bundle_sha256:
        raise SystemExit('LOAD bundle differs from the one the load oracle compared with R11')
    run(['cargo', 'build', '--offline', '--locked', '--release', '--manifest-path', 'phone/adspstartcheck/Cargo.toml',
         '--target', 'aarch64-unknown-none', '--target-dir', str(out / 'cargo-checker')], root / 'dross')
    run(['python3', 'rv64/module.py', str(out / 'cargo-checker/aarch64-unknown-none/release/phone-adsp-startcheck'),
         str(out / 'phone-adsp-startcheck.elf')], root / 'dross')
    run(['python3', 'phone/build_enchilada.py', '--stock-dtb', str(out / 'stock-input.dtb'),
         '--mainline-dtb', str(out / 'mainline-input.dtb'), '--out', str(out), '--config', str(out / 'input.conf'),
         '--module', 'phone-adsp-startcheck=' + str(out / 'phone-adsp-startcheck.elf'),
         '--module', 'adsp-mdt=' + str(out / 'adsp.mdt'), '--module', 'adsp-loads=' + str(out / 'adsp-loads.bin'),
         '--probe-watchdog'], root / 'dross', CARGO_TARGET_DIR=str(out / 'cargo'))
shutil.copyfile(out / 'cargo/aarch64-unknown-none-softfloat/release/dross', out / 'kernel.elf')
import sys
sys.path.insert(0, str(root / 'dross/phone'))
import enchilada_dtb, fdt  # noqa: E401,E402
board = enchilada_dtb.board(fdt.parse((out / 'mainline-input.dtb').read_bytes()))
graphs, unknown, changed = {}, [], []
for label, base in [('kernel', out / 'cargo/aarch64-unknown-none-softfloat'), ('init', out / 'cargo/aarch64-unknown-none'),
                    ('build', out / 'cargo/release'), ('checker', out / 'cargo-checker/aarch64-unknown-none'),
                    ('bundle', out / 'cargo-driver/release')]:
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
names = ['kernel.elf', 'dross.Image', 'init.elf', f'dross-{board}.dtb', 'phone-adsp-startcheck.elf', 'input.conf',
         'init.conf', 'adsp.mdt', 'adsp-loads.bin', 'native.bundle', f'dross-{board}.img', 'build.log']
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
    'scope': 'ADSP power, PAS1 InitImage/MemSetup, LOAD of 13 segments, AuthAndReset, bounded SMP2P ready wait, '
             'LPASS GLINK items 478/479, version negotiation, apr_audio_svc open, one AVCS GET_STATE, '
             'reboot with the ADSP running. No PAS1 shutdown, AFE, ASM, ADM or audio output.',
}
record.parent.mkdir(parents=True, exist_ok=True)
record.write_text(json.dumps(x, indent=1) + '\n')
print(json.dumps({'record': str(record), 'pass': x['pass_all_linked_inputs_unchanged'],
                  'graphs': {k: len(v) for k, v in graphs.items()}, 'unknown': len(unknown), 'changed': len(changed),
                  'board': board, 'image': artifacts[f'dross-{board}.img']}, indent=1))
if unknown or changed:
    raise SystemExit('Linked source proof refused; do not boot this image')
