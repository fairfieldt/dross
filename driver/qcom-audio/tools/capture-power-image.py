#!/usr/bin/env python3
"""Capture fixed power-only checkers and a source-stable native kernel.

This builds no phone image and performs no device operation. The caller supplies
an already qualified init/board DTB; the parent packs fresh boot entropy later.
"""
import argparse
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import shlex
import shutil
import subprocess

p = argparse.ArgumentParser(description=__doc__)
p.add_argument('--out', type=Path, required=True)
p.add_argument('--init', type=Path, required=True)
p.add_argument('--dtb', type=Path, required=True)
p.add_argument('--receipt', type=Path, required=True)
p.add_argument('--qualified-deps', type=Path, action='append', required=True,
               help='Prior qualification Cargo target; seeds exact registry/build source inputs before capture')
a = p.parse_args()
root = Path(__file__).resolve().parents[3]
out = a.out.resolve()
assert 'target' in out.relative_to(root).parts, 'generated outputs belong under target/'
out.mkdir(parents=True, exist_ok=True)
sha = lambda path: hashlib.sha256(path.read_bytes()).hexdigest()
def label(path):
    return str(path.relative_to(root)) if path.is_relative_to(root) else str(path)

def dependencies(directory):
    result = set()
    for path in directory.rglob('*.d'):
        for line in path.read_text().replace('\\\n', '').splitlines():
            if ': ' not in line or line.startswith('#'):
                continue
            for value in shlex.split(line.split(': ', 1)[1]):
                dep = Path(value)
                if not dep.is_absolute():
                    dep = root / dep
                if dep.is_file():
                    result.add(dep.resolve())
    return result

def source_file(path):
    return not path.is_relative_to(root / 'dross/target') and not path.is_relative_to(root / 'driver/target')
sys_path = root / 'dross/phone/fdt.py'
spec = importlib.util.spec_from_file_location('phone_fdt', sys_path)
fdt = importlib.util.module_from_spec(spec)
spec.loader.exec_module(fdt)
tree = fdt.parse(a.dtb.read_bytes())
assert tree.find('/chosen').props.get('dross,native-probe-watchdog') == b''
shutil.copyfile(a.init, out / 'init.elf')
shutil.copyfile(a.dtb, out / 'dross-enchilada.dtb')

def inventory():
    result = {}
    for prefix in ['driver', 'dross']:
        for directory, dirs, files in os.walk(root / prefix):
            dirs[:] = [d for d in dirs if d not in ['target', '.git', '__pycache__']]
            for name in files:
                path = Path(directory) / name
                if path.suffix in ['.rs', '.toml', '.lock', '.S', '.ld', '.py']:
                    result[str(path.relative_to(root))] = sha(path)
    for path in [out / 'init.elf', out / 'dross-enchilada.dtb']:
        result[str(path.relative_to(root))] = sha(path)
    for directory in a.qualified_deps:
        for path in dependencies(directory.resolve()):
            if source_file(path):
                result[label(path)] = sha(path)
                for parent in path.parents:
                    if (parent / 'Cargo.toml').is_file():
                        result[label(parent / 'Cargo.toml')] = sha(parent / 'Cargo.toml')
                        break
    return result

before = inventory()
commands = []
env = dict(os.environ, DROSS_A64_INIT=str(out / 'init.elf'))
def run(command):
    commands.append([str(x) for x in command])
    subprocess.run(commands[-1], cwd=root, env=env, check=True)

run(['cargo', 'build', '--locked', '--release', '--manifest-path', 'dross/Cargo.toml',
     '-p', 'dross', '--target', 'aarch64-unknown-none-softfloat', '--target-dir', out / 'cargo'])
run(['cargo', 'build', '--locked', '--release', '--manifest-path', 'dross/phone/adsppowercheck/Cargo.toml',
     '--target', 'aarch64-unknown-none', '--target-dir', out / 'checker-cargo'])
kernel = out / 'cargo/aarch64-unknown-none-softfloat/release/dross'
shutil.copyfile(kernel, out / 'dross.elf')
objcopy = Path('/opt/homebrew/Cellar/llvm/20.1.8/bin/llvm-objcopy')
run([objcopy, '-O', 'binary', out / 'dross.elf', out / 'dross.Image'])
run(['python3', 'dross/aarch64/image.py', out / 'dross.elf', out / 'comparison.Image'])
assert (out / 'comparison.Image').read_bytes() == (out / 'dross.Image').read_bytes()
(out / 'comparison.Image').unlink()
names = ['phone-adsp-powercheck', 'phone-adsp-power-coexist-check']
for name in names:
    run(['python3', 'dross/rv64/module.py', out / 'checker-cargo/aarch64-unknown-none/release' / name,
         out / (name + '.elf')])
    handles = '@resource/qcom-adsp-power=resource/qcom-adsp-power'
    if name == names[1]:
        handles = '@resource/qcom-mss-power=resource/qcom-mss-power ' + handles
    (out / (name + '.conf')).write_text(f'check-timeout 25000\nnative-check {name} 0 {handles}\nsleep 5000\nreboot\n')

inputs = set()
for directory in [out / 'cargo', out / 'checker-cargo']:
    for dep in dependencies(directory):
        if source_file(dep):
            inputs.add(dep)
            for parent in dep.parents:
                if (parent / 'Cargo.toml').is_file():
                    inputs.add(parent / 'Cargo.toml')
                    if (parent / 'build.rs').is_file():
                        inputs.add(parent / 'build.rs')
                    break
inputs.update(root / x for x in ['dross/Cargo.toml', 'dross/Cargo.lock', 'dross/.cargo/config.toml',
    'dross/kernel/aarch64.ld', 'dross/phone/adsppowercheck/Cargo.lock',
    'dross/aarch64/image.py', 'dross/rv64/module.py', 'dross/phone/fdt.py'])
inputs.add(Path(__file__).resolve())
inputs.update([out / 'init.elf', out / 'dross-enchilada.dtb'])
observed = {label(path): sha(path) for path in sorted(inputs)}
unknown = [name for name in observed if name not in before]
changed = [name for name, digest in observed.items() if before.get(name) != digest]
assert not unknown and not changed, {'unknown': unknown, 'changed': changed}
data = (out / 'dross.elf').read_bytes()
init = (out / 'init.elf').read_bytes()
assert data.count(init) == 1, 'exact supplied init must be embedded once'
artifacts = ['dross.elf', 'dross.Image', 'init.elf', 'dross-enchilada.dtb']
artifacts += [n + suffix for n in names for suffix in ['.elf', '.conf']]
record = dict(pass_=True, scope=__doc__, commands=commands,
    environment={'DROSS_A64_INIT': env['DROSS_A64_INIT']},
    source_sha256=observed, changed_sources=changed, unknown_sources=unknown,
    stable_input_count=len(observed), source_commit=subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=root, text=True).strip(),
    toolchain=subprocess.check_output(['rustc', '-Vv'], text=True),
    objcopy_sha256=sha(objcopy), embedded_init_offset=data.index(init),
    artifacts={n:dict(path=str((out/n).relative_to(root)),bytes=(out/n).stat().st_size,sha256=sha(out/n)) for n in artifacts},
    hardware_operations=0, qualification='Source/build/CPU qualification only. Parent review and a fresh-entropy phone image are required before hardware.')
record['pass'] = record.pop('pass_')
a.receipt.parent.mkdir(parents=True, exist_ok=True)
a.receipt.write_text(json.dumps(record, indent=2) + '\n')
print(json.dumps({'pass': True, 'stable_inputs': len(observed), 'receipt': str(a.receipt)}, indent=2))
