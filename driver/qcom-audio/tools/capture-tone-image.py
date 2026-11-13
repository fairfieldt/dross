#!/usr/bin/env python3
"""Build the ADSP speaker tone boot image and record every linked source; no phone commands.

The image takes UFS power and installs its Apps SMMU domain (the ADSP's ASM
bank for stream 0x1821 sits beside it; UFS is never used), then runs the ADSP
start image's sequence (power, PAS1 InitImage/MemSetup, LOAD, AuthAndReset,
SMP2P ready, LPASS GLINK, apr_audio_svc, AVCS GET_STATE), then one 5.0 s,
-12 dBFS, 1 kHz diagnostic tone through the MAX98927 speaker amplifier (speaker
+3 dB, digital -2 dB) with the I2S pads and amplifier status read before, during
and after it and one audio-verdict line, closes everything with the amplifier
off and reboots with the ADSP running. It never calls the PAS1 shutdown. Inputs are the hash-pinned OEM files
and the board DTBs, read from results/; outputs go to --out under target/.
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
for f in [root / 'dross/Cargo.lock', root / 'driver/Cargo.lock', root / 'dross/phone/adsptonecheck/Cargo.lock',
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
if input_before['adsp.mdt']['sha256'] != MDT_SHA256:
    raise SystemExit('adsp.mdt does not match the pinned OEM metadata')
out.mkdir(parents=True)
shutil.copyfile(inputs['stock'], out / 'stock-input.dtb')
shutil.copyfile(inputs['mainline'], out / 'mainline-input.dtb')
shutil.copyfile(firmware['adsp.mdt'], out / 'adsp.mdt')
# init take_ends resolves @SOURCE=DESTINATION: module/adsp-mdt becomes the checker's `mdt`.
args = ['@resource/qcom-ufs-power=resource/qcom-ufs-power', '@resource/qcom-ufs-dma=resource/qcom-ufs-dma',
        '%qcom-ufs-dma-group=$qcom-ufs-dma-group', '@resource/qcom-adsp-power=resource/qcom-adsp-power', '@resource/qcom-adsp-prepare=resource/qcom-adsp-prepare',
        '@resource/qcom-adsp-start=resource/qcom-adsp-start', '@module/adsp-mdt=mdt', '@module/adsp-loads=loads']
# Before the ADSP runs the checker parks on failure and the watchdog resets the
# phone. After the tone (played or not) the kernel has turned the amplifier off,
# so the checker exits (0 or 1) and init reboots. The tone ends at least 3 s
# before the ADSP lifecycle guard, leaving room for this sleep and the reboot.
(out / 'input.conf').write_text('check-timeout 25000\nnative-check phone-adsp-tonecheck 0 ' + ' '.join(args) + '\nsleep 1000\nreboot\n')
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
    if sha(out / 'adsp-loads.bin') != BUNDLE_SHA256:
        raise SystemExit('LOAD bundle differs from the one the load oracle compared with R11')
    run(['cargo', 'build', '--offline', '--locked', '--release', '--manifest-path', 'phone/adsptonecheck/Cargo.toml',
         '--target', 'aarch64-unknown-none', '--target-dir', str(out / 'cargo-checker')], root / 'dross')
    run(['python3', 'rv64/module.py', str(out / 'cargo-checker/aarch64-unknown-none/release/phone-adsp-tonecheck'),
         str(out / 'phone-adsp-tonecheck.elf')], root / 'dross')
    run(['python3', 'phone/build_enchilada.py', '--stock-dtb', str(out / 'stock-input.dtb'),
         '--mainline-dtb', str(out / 'mainline-input.dtb'), '--out', str(out), '--config', str(out / 'input.conf'),
         '--module', 'phone-adsp-tonecheck=' + str(out / 'phone-adsp-tonecheck.elf'),
         '--module', 'adsp-mdt=' + str(out / 'adsp.mdt'), '--module', 'adsp-loads=' + str(out / 'adsp-loads.bin'),
         '--probe-watchdog'], root / 'dross', CARGO_TARGET_DIR=str(out / 'cargo'))
shutil.copyfile(out / 'cargo/aarch64-unknown-none-softfloat/release/dross', out / 'kernel.elf')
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
names = ['kernel.elf', 'dross.Image', 'init.elf', 'dross-enchilada.dtb', 'phone-adsp-tonecheck.elf', 'input.conf',
         'init.conf', 'adsp.mdt', 'adsp-loads.bin', 'native.bundle', 'dross-enchilada.img', 'build.log']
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
    'scope': 'UFS power and Apps SMMU domain (UFS unused), ADSP power, PAS1 InitImage/MemSetup, LOAD of 13 segments, '
             'AuthAndReset, bounded SMP2P ready wait, LPASS GLINK, apr_audio_svc, one AVCS GET_STATE, private Apps SMMU '
             'bank for ADSP stream 0x1821, MAX98927 reset and muted R11 setup (speaker +3 dB, digital -2 dB), QUAT MI2S pads, '
             'one 5.0 s -12 dBFS 1 kHz tone (AFE clock/I2S/start, ASM map/open/format/run/50 writes/EOS, ADM open/route), '
             'read-only diagnostics (pad input-bit sampling of GPIO58/59/61 idle, before, 1 s in and after; MAX98927 '
             'interrupt raw/state/flag, clock monitor, brownout and enables; SMMU fault registers; audio-verdict line), '
             'amplifier off and reset low, close/unmap/ADM close/AFE stop/clock off, pads restored, reboot with the ADSP '
             'running. No PAS1 shutdown, TX port, codec, microphone or amplifier feedback.',
}
record.parent.mkdir(parents=True, exist_ok=True)
record.write_text(json.dumps(x, indent=1) + '\n')
print(json.dumps({'record': str(record), 'pass': x['pass_all_linked_inputs_unchanged'],
                  'graphs': {k: len(v) for k, v in graphs.items()}, 'unknown': len(unknown), 'changed': len(changed),
                  'image': artifacts['dross-enchilada.img']}, indent=1))
if unknown or changed:
    raise SystemExit('Linked source proof refused; do not boot this image')
