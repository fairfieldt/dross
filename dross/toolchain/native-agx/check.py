#!/usr/bin/env python3
"""Link the genuine capability adapter and qualified Honeykrisp archives.

This is a CPU/static-link audit. The carrier has no native entry contract and
must never be launched as a process or used as GPU execution evidence.
"""
import argparse
import importlib.util
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys

sys.dont_write_bytecode = True
HERE = Path(__file__).resolve().parent
sys.path.insert(0, str((HERE / '../mesa').resolve()))
spec = importlib.util.spec_from_file_location('asahi_tools', HERE / '../mesa/build-asahi.py')
tools = importlib.util.module_from_spec(spec)
spec.loader.exec_module(tools)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--mesa-root', type=Path, required=True)
    parser.add_argument('--mesa-record', type=Path, required=True)
    parser.add_argument('--adapter', type=Path, required=True)
    parser.add_argument('--generated', type=Path, required=True)
    parser.add_argument('--out', type=Path, required=True)
    args = parser.parse_args()
    root, out, generated = args.mesa_root.resolve(), args.out.resolve(), args.generated.resolve()
    adapter = args.adapter.resolve()
    if 'target' not in root.parts or 'target' not in generated.parts or 'target' not in adapter.parts:
        parser.error('generated inputs and outputs belong under target/')
    if 'target' in out.parts:
        parser.error('persistent evidence must be outside target/')
    record = json.loads(args.mesa_record.read_text())
    for target, expected in record['libraries'].items():
        if tools.archive_identity(root / 'build-asahi' / target, root) != expected:
            parser.error('changed native archive or thin member: ' + target)
    for target, expected in record['drm_libraries'].items():
        if tools.archive_identity(root / target, root) != expected:
            parser.error('changed native libdrm archive: ' + target)
    if tools.archive_identity(root / 'cxx/libnativecxx.a', root) != record['cxx_archive']:
        parser.error('changed native C++ runtime')
    out.mkdir(parents=True, exist_ok=False)
    generated.mkdir(parents=True, exist_ok=True)
    source = root / 'source/mesa-26.1.6'
    env = dict(os.environ, PYTHONDONTWRITEBYTECODE='1')
    carrier = HERE / '../mesa/asahi-carrier.c'
    object_path = generated / 'asahi-carrier.o'
    tools.run(out, 'carrier-compile', [HERE / '../mesa/compiler.py', '--dross-arch=aarch64',
              '-O2', '-fno-lto', '-I' + str(source / 'include'), '-c', carrier, '-o', object_path], env=env)
    exclude = {'libvulkan_lite_runtime.a', 'libvulkan_lite_instance.a',
               'libvulkan_runtime.a', 'libvulkan_instance.a', 'libhk.a', 'libvulkan_asahi.a'}
    libraries = [root / 'build-asahi' / target for target in record['libraries']
                 if Path(target).name not in exclude]
    libraries += [root / target for target in record['drm_libraries']]
    # The Rust adapter staticlib owns its canonical C runtime and Rust std.
    # Adding the earlier standalone runtime here creates duplicate providers.
    libraries += [root / 'cxx/libnativecxx.a', adapter]
    executable = generated / 'asahi-carrier'
    linker = Path(shutil.which('zig')).resolve()
    command = [linker, 'ld.lld', '-m', 'aarch64elf', '-static', '--gc-sections', '--error-limit=0',
               '-e', 'dross_asahi_link_carrier', object_path,
               '--whole-archive', root / 'build-asahi/src/asahi/vulkan/libhk.a', '--no-whole-archive',
               '--start-group', *libraries, '--end-group', '-o', executable]
    (out / 'carrier-link-command.json').write_text(json.dumps([str(v) for v in command], indent=2) + '\n')
    with (out / 'carrier-link.log').open('w') as stream:
        result = subprocess.run([str(v) for v in command], env=env, stdout=stream, stderr=subprocess.STDOUT)
    output = (out / 'carrier-link.log').read_text()
    unresolved = sorted(set(re.findall(r'undefined symbol: ([^\n]+)', output)))
    identity = {'mesa_record_sha256': tools.sha(args.mesa_record),
                'adapter_archive_sha256': tools.sha(adapter), 'carrier_source_sha256': tools.sha(carrier),
                'linker_sha256': tools.sha(linker), 'hardware_operations': 0,
                'exit_code': result.returncode, 'unresolved_symbols': unresolved,
                'bootable_application': False,
                'source_sha256': {str(p.relative_to(HERE)): tools.sha(p)
                    for p in sorted(HERE.rglob('*')) if p.is_file()
                    and 'target' not in p.relative_to(HERE).parts and '.git' not in p.parts}}
    if not result.returncode:
        identity['executable_sha256'] = tools.sha(executable)
        nm = '/opt/homebrew/opt/llvm@20/bin/llvm-nm'
        symbols = subprocess.check_output([nm, '-g', '--defined-only', executable], text=True)
        (out / 'defined-symbols.txt').write_text(symbols)
        identity['strong_discovery'] = all(re.search(r'\bT ' + name + r'$', symbols, re.M) for name in
            ['drmGetDevice2', 'drmGetDevices2', 'drmFreeDevice', 'drmFreeDevices'])
        identity['unprefixed_private_gpu_symbols'] = sorted(set(re.findall(
            r'\bT (open|close|ioctl|mmap|munmap|opendir|closedir|stat|fstat|access|lseek|unlink)$', symbols, re.M)))
    identity['qualified'] = (not result.returncode and identity['strong_discovery']
                             and not identity['unprefixed_private_gpu_symbols'])
    (out / 'link.json').write_text(json.dumps(identity, indent=2) + '\n')
    print('native AGX carrier link:', 'PASS' if identity['qualified'] else 'FAILED',
          f'({len(unresolved)} unresolved symbols)')
    if result.returncode:
        print(output[-12000:], file=sys.stderr)
    raise SystemExit(0 if identity['qualified'] else 1)


if __name__ == '__main__':
    main()
