#!/usr/bin/env python3
"""CPU/static link of native GL/GLES, Zink, Honeykrisp and the actual adapter.

The carrier has a genuine noreturn failure-retention hook but no native startup
contract. It must never be launched or reported as accelerated GL acceptance.
"""
import argparse
import importlib.util
import json
from pathlib import Path
import re
import shutil
import subprocess
import sys

sys.dont_write_bytecode = True
HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
spec = importlib.util.spec_from_file_location('zink_asahi_tools', HERE.parent / 'build-asahi.py')
tools = importlib.util.module_from_spec(spec)
spec.loader.exec_module(tools)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--build-root', required=True, type=Path)
    parser.add_argument('--build-record', required=True, type=Path)
    parser.add_argument('--adapter', required=True, type=Path)
    parser.add_argument('--adapter-record', required=True, type=Path)
    parser.add_argument('--out', required=True, type=Path)
    args = parser.parse_args()
    root, adapter, out = args.build_root.resolve(), args.adapter.resolve(), args.out.resolve()
    if 'target' not in root.parts or 'target' not in adapter.parts or 'target' in out.parts:
        parser.error('generated files belong under target; use new persistent evidence')
    record = json.loads(args.build_record.read_text())
    admitted = json.loads(args.adapter_record.read_text())
    if not record.get('complete') or not record.get('libraries') or Path(record['build_root']) != root:
        parser.error('a completed coherent build record is required')
    if admitted['exit_code'] or tools.sha(adapter) != admitted['archive_sha256']:
        parser.error('adapter differs from its qualified native build')
    qualified = Path(record['qualified_root'])
    for name, expected in record['libraries'].items():
        if tools.archive_identity(root / 'build' / name, root) != expected:
            parser.error('changed coherent Mesa archive/thin member: ' + name)
    if tools.archive_identity(root / 'frontend/libdross_gl_frontend.a', root) != record['frontend_archive']:
        parser.error('changed real GL frontend')
    if tools.sha(root / 'frontend/carrier.o') != record['carrier_object_sha256']:
        parser.error('changed CPU carrier')
    for name, expected in record['drm_libraries'].items():
        if tools.archive_identity(qualified / name, qualified) != expected:
            parser.error('changed qualified libdrm input')
    if tools.archive_identity(qualified / 'cxx/libnativecxx.a', qualified) != record['cxx_archive']:
        parser.error('changed qualified C++ input')
    exclude = {'libvulkan_lite_runtime.a', 'libvulkan_lite_instance.a', 'libvulkan_runtime.a',
               'libvulkan_instance.a', 'libhk.a', 'libvulkan_asahi.a'}
    libraries = [root / 'frontend/libdross_gl_frontend.a']
    libraries += [root / 'build' / name for name in record['libraries'] if Path(name).name not in exclude]
    libraries += [qualified / name for name in record['drm_libraries']]
    # Canonical C runtime/Rust std are already in the adapter staticlib.
    libraries += [qualified / 'cxx/libnativecxx.a', adapter]
    out.mkdir(parents=True, exist_ok=False)
    generated = root / 'carrier'
    generated.mkdir(exist_ok=True)
    executable = generated / 'native-gl-carrier'
    linker = Path(shutil.which('zig')).resolve()
    command = [linker, 'ld.lld', '-m', 'aarch64elf', '-static', '--gc-sections', '--error-limit=0',
               '-e', 'dross_zink_link_carrier', root / 'frontend/carrier.o',
               '--whole-archive', root / 'build/src/asahi/vulkan/libhk.a', '--no-whole-archive',
               '--start-group', *libraries, '--end-group', '-o', executable]
    (out / 'link-command.json').write_text(json.dumps([str(v) for v in command],indent=2)+'\n')
    with (out / 'link.log').open('w') as stream:
        result = subprocess.run([str(v) for v in command],stdout=stream,stderr=subprocess.STDOUT)
    text = (out / 'link.log').read_text()
    unresolved = sorted(set(re.findall(r'undefined symbol: ([^\n]+)',text)))
    identity = {'exit_code':result.returncode,'unresolved_symbols':unresolved,
                'build_record_sha256':tools.sha(args.build_record),
                'adapter_record_sha256':tools.sha(args.adapter_record),'adapter_sha256':tools.sha(adapter),
                'native_build_identity':record['native_build_identity'],'linker_sha256':tools.sha(linker),
                'hardware_operations':0,'accelerated_gl_accepted':False,'bootable_application':False,
                'failure_custody_hook':'carrier-only real noreturn native sleep; no successful drain substitute',
                'source_sha256':{str(p.relative_to(HERE)):tools.sha(p) for p in sorted(HERE.rglob('*'))
                                 if p.is_file() and '__pycache__' not in p.parts}}
    if not result.returncode:
        # Static Mesa objects intentionally hide their functions. LLD may
        # localize them; a strong local text definition is still real code.
        symbols = subprocess.check_output(['/opt/homebrew/opt/llvm@20/bin/llvm-nm','--defined-only',executable],text=True)
        (out / 'defined-symbols.txt').write_text(symbols)
        required = ['dross_gl_create_hardware','dross_gl_drain','dross_gl_get_proc_address',
                    'st_api_create_context','_mesa_glapi_get_proc_address','zink_create_screen',
                    'hk_GetInstanceProcAddr','dross_agx_initialize','drmGetDevices2','dross_gpu_ioctl']
        identity['required_symbols'] = {name:bool(re.search(r'\b[Tt] '+name+r'$',symbols,re.M)) for name in required}
        identity['unprefixed_private_gpu_symbols'] = sorted(set(re.findall(
            r'\b[Tt] (open|close|ioctl|mmap|munmap|opendir|closedir|stat|fstat|access|lseek|unlink)$',symbols,re.M)))
        identity['executable_sha256'] = tools.sha(executable)
    identity['qualified'] = (not result.returncode and all(identity['required_symbols'].values())
                             and not identity['unprefixed_private_gpu_symbols'])
    (out / 'link.json').write_text(json.dumps(identity,indent=2)+'\n')
    print('coherent native GL/Zink/Honeykrisp link:', 'PASS' if identity['qualified'] else 'FAILED',
          f'({len(unresolved)} unresolved symbols)')
    if result.returncode:
        print(text[-14000:],file=sys.stderr)
    raise SystemExit(0 if identity['qualified'] else 1)


if __name__ == '__main__':
    main()
