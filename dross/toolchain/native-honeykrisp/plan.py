#!/usr/bin/env python3
"""Verify the single coherent Mesa provider and emit transitive Cargo links.

Archives remain external rather than being flattened into an rlib. Preserve
Honeykrisp's real weak-dispatch implementation whole; common GL/NIR/util
objects retain ordinary archive extraction and one canonical runtime.
"""
import argparse
import importlib.util
import json
from pathlib import Path
import sys

sys.dont_write_bytecode = True
HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent/'mesa'))
spec = importlib.util.spec_from_file_location('provider_asahi_tools', HERE.parent/'mesa/build-asahi.py')
tools = importlib.util.module_from_spec(spec)
spec.loader.exec_module(tools)


def safe(path):
    text = str(path)
    if any(c in text for c in ['\n','\r','\0']):
        raise ValueError('invalid Cargo input path')
    return text


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--root',type=Path,required=True)
    parser.add_argument('--record',type=Path,required=True)
    parser.add_argument('--out-dir',type=Path,required=True)
    parser.add_argument('--gl-only',action='store_true',
                        help='GL, Gallium and Zink without Honeykrisp, for a program whose Vulkan driver is a module')
    args = parser.parse_args()
    root, record_path = args.root.resolve(), args.record.resolve()
    record = json.loads(record_path.read_text())
    if not record.get('complete') or Path(record['build_root']).resolve()!=root:
        raise ValueError('completed coherent Mesa build required')
    honeykrisp = record.get('arch','aarch64') == 'aarch64'
    if not {'gallium-drivers=softpipe,zink','opengl=true','gles2=enabled'} <= set(record['options']):
        raise ValueError('use one coherent native GL/Zink configuration')
    if 'vulkan-drivers=asahi' not in record['options'] and (honeykrisp or not args.gl_only):
        raise ValueError('use one coherent native GL/Zink/Honeykrisp configuration')
    if record.get('unprefixed_gpu_os_symbols') != []:
        raise ValueError('qualified private GPU namespace required')
    if record.get('unprefixed_public_gl_symbols') != []:
        raise ValueError('qualified private GL namespace required')
    qualified = Path(record['qualified_root'])
    watches = [record_path,root/'frontend/libdross_gl_frontend.a']
    compiler = record['compiler']
    for name,expected in compiler['headers'].items():
        path = HERE.parent/name
        if tools.sha(path)!=expected:
            raise ValueError('changed qualified native C ABI header: '+name)
        watches.append(path)
    for path,key in [(HERE.parent/'mesa/compiler.py','compiler_sha256'),
                     (HERE.parent/'mesa/gpu_namespace.py','namespace_sha256'),
                     (HERE.parent/'native-gpu/symbols.map','map_sha256')]:
        if tools.sha(path)!=compiler[key]:
            raise ValueError('changed qualified Mesa compiler/namespace input: '+str(path))
        watches.append(path)
    for name,expected in record['libraries'].items():
        if tools.archive_identity(root/'build'/name,root)!=expected:
            raise ValueError('changed Mesa archive/thin member: '+name)
        watches += [root/'build'/name,*[root/p for p in expected['thin_members']]]
    if tools.archive_identity(root/'frontend/libdross_gl_frontend.a',root)!=record['frontend_archive']:
        raise ValueError('changed coherent GL frontend')
    for name,expected in record['drm_libraries'].items():
        if tools.archive_identity(qualified/name,qualified)!=expected:
            raise ValueError('changed qualified libdrm')
        watches.append(qualified/name)
    if tools.archive_identity(qualified/'cxx/libnativecxx.a',qualified)!=record['cxx_archive']:
        raise ValueError('changed qualified C++ archive')
    watches.append(qualified/'cxx/libnativecxx.a')
    exclude = {'libvulkan_lite_runtime.a','libvulkan_lite_instance.a','libvulkan_runtime.a',
               'libvulkan_instance.a','libhk.a','libvulkan_asahi.a'}
    if args.gl_only:
        # The driver is in the program's module (toolchain/driver-module); nothing here may bring a second one.
        libraries = [(root/'frontend/libdross_gl_frontend.a',False)]
        libraries += [(root/'build'/name,False) for name in record['libraries']
                      if Path(name).name not in exclude and not name.startswith(('src/asahi/','src/poly/'))]
        # Gallium's winsys helpers name libdrm; with no device files here, its calls fail.
        libraries += [(qualified/name,False) for name in record['drm_libraries']]
    else:
        libraries = [(root/'build/src/asahi/vulkan/libhk.a',True),
                     (root/'frontend/libdross_gl_frontend.a',False)]
        libraries += [(root/'build'/name,False) for name in record['libraries'] if Path(name).name not in exclude]
        libraries += [(qualified/name,False) for name in record['drm_libraries']]
    libraries.append((qualified/'cxx/libnativecxx.a',False))
    names = set()
    for path,whole in libraries:
        name = path.stem.removeprefix('lib')
        if name in names: raise ValueError('ambiguous native archive name: '+name)
        names.add(name)
        print('cargo:rustc-link-search=native='+safe(path.parent))
        print('cargo:rustc-link-lib=static:'+('+whole-archive,' if whole else '')+'-bundle='+name)
    for path in sorted(set(watches)):
        print('cargo:rerun-if-changed='+safe(path))
    print('cargo:rerun-if-changed='+safe(HERE.parent/'mesa/build-asahi.py'))
    print('cargo:rerun-if-changed='+safe(HERE.parent/'mesa/gpu_namespace.py'))
    output = {'native_build_identity':record['native_build_identity'],
              'record_sha256':tools.sha(record_path),
              'libraries':[{'path':str(p),'whole':w,'sha256':tools.sha(p)} for p,w in libraries],
              'bundled_archives':False,'hardware_operations':0}
    args.out_dir.mkdir(parents=True,exist_ok=True)
    (args.out_dir/('gl-link-plan.json' if args.gl_only else 'honeykrisp-link-plan.json')).write_text(json.dumps(output,indent=2)+'\n')


if __name__=='__main__':
    main()
