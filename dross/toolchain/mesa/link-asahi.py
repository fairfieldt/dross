#!/usr/bin/env python3
"""Audit the reachable native Honeykrisp link without hardware or transport stubs.

The carrier has no native startup contract and must not be booted. An unresolved
GPU OS boundary is a failure to link, recorded for implementation by the owner.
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
spec = importlib.util.spec_from_file_location('asahi_build_tools', HERE / 'build-asahi.py')
tools = importlib.util.module_from_spec(spec)
spec.loader.exec_module(tools)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--build-root', type=Path, required=True)
    parser.add_argument('--build-record', type=Path, required=True)
    parser.add_argument('--runtime-archive', type=Path, required=True)
    parser.add_argument('--out', type=Path, required=True)
    args = parser.parse_args()
    root, out = args.build_root.resolve(), args.out.resolve()
    if 'target' not in root.parts or 'target' in out.parts:
        parser.error('use a target build root and new persistent evidence outside target')
    record = json.loads(args.build_record.read_text())
    if not record.get('libraries'):
        parser.error('a completed native archive build record is required')
    runtime = args.runtime_archive.resolve()
    if tools.sha(runtime) != record['runtime_archive_sha256']:
        parser.error('native runtime differs from the qualified archive build')
    for target, expected in record['libraries'].items():
        if tools.archive_identity(root / 'build-asahi' / target, root) != expected:
            parser.error('changed native archive or thin member: ' + target)
    for target, expected in record['drm_libraries'].items():
        if tools.archive_identity(root / target, root) != expected:
            parser.error('changed native libdrm archive: ' + target)
    if tools.archive_identity(root / 'cxx/libnativecxx.a', root) != record['cxx_archive']:
        parser.error('changed native C++ runtime')
    out.mkdir(parents=True, exist_ok=False)
    generated = root / 'carrier'
    generated.mkdir(exist_ok=True)
    source = root / 'source/mesa-26.1.6'
    compiler = HERE / 'compiler.py'
    object_path = generated / 'asahi-carrier.o'
    env = dict(os.environ, PYTHONDONTWRITEBYTECODE='1')
    command = [compiler, '--dross-arch=aarch64', '-O2', '-fno-lto',
               '-I' + str(source / 'include'), '-c', HERE / 'asahi-carrier.c', '-o', object_path]
    tools.run(out, 'carrier-compile', command, env=env)

    aggregate = root / 'build-asahi/src/asahi/vulkan/libhk.a'
    # libhk already includes the full Vulkan runtime and instance through Mesa's
    # link_whole dependencies. The public aggregate additionally flattens normal
    # dependencies and repeats generated helpers. Preserve libhk's real weak
    # dispatch whole, then extract its remaining dependencies normally.
    exclude = {'libvulkan_lite_runtime.a', 'libvulkan_lite_instance.a',
               'libvulkan_runtime.a', 'libvulkan_instance.a',
               'libhk.a', 'libvulkan_asahi.a'}
    libraries = [root / 'build-asahi' / target for target in record['libraries']
                 if Path(target).name not in exclude]
    libraries += [root / target for target in record['drm_libraries']]
    libraries += [root / 'cxx/libnativecxx.a', runtime]
    executable = generated / 'asahi-carrier'
    linker = Path(shutil.which('zig')).resolve()
    command = [linker, 'ld.lld', '-m', 'aarch64elf', '-static', '--gc-sections', '--error-limit=0',
               '-e', 'dross_asahi_link_carrier', object_path,
               '--whole-archive', aggregate, '--no-whole-archive',
               '--start-group', *libraries, '--end-group', '-o', executable]
    (out / 'carrier-link-command.json').write_text(
        json.dumps([str(value) for value in command], indent=2) + '\n')
    with (out / 'carrier-link.log').open('w') as stream:
        result = subprocess.run([str(value) for value in command], env=env,
                                stdout=stream, stderr=subprocess.STDOUT)
    output = (out / 'carrier-link.log').read_text()
    unresolved = sorted(set(re.findall(r'undefined symbol: ([^\n]+)', output)))
    identity = {'source_sha256': tools.sha(HERE / 'asahi-carrier.c'),
                'archive_build_record_sha256': tools.sha(args.build_record),
                'runtime_sha256': tools.sha(runtime), 'hardware_operations': 0,
                'linker_sha256': tools.sha(linker),
                'exit_code': result.returncode, 'unresolved_symbols': unresolved,
                'bootable_application': False}
    if not result.returncode:
        identity['executable_sha256'] = tools.sha(executable)
    (out / 'link.json').write_text(json.dumps(identity, indent=2) + '\n')
    print('carrier link:', 'PASS' if result.returncode == 0 else 'FAILED',
          f'({len(unresolved)} unresolved symbols)')
    if result.returncode:
        print(output[-10000:], file=sys.stderr)
    raise SystemExit(result.returncode)


if __name__ == '__main__':
    main()
