#!/usr/bin/env python3
"""Qualify exact Turnip archive members and emit native Cargo links, no GPU."""
import argparse,hashlib,importlib.util,json,subprocess,sys
from pathlib import Path
sys.dont_write_bytecode=True
HERE=Path(__file__).resolve().parent;REPO=HERE.parents[2];MESA=HERE.parent/'mesa';sys.path.insert(0,str(MESA))
spec=importlib.util.spec_from_file_location('qualified_turnip_tools',MESA/'build-asahi.py');tools=importlib.util.module_from_spec(spec);spec.loader.exec_module(tools)
p=argparse.ArgumentParser(description=__doc__);p.add_argument('--root',type=Path,required=True);p.add_argument('--record',type=Path,required=True);p.add_argument('--out-dir',type=Path,required=True);a=p.parse_args();root=a.root.resolve();r=json.loads(a.record.read_text());out=a.out_dir.resolve()
if not r.get('libraries')or r.get('unprefixed_gpu_os_symbols')!=[]:raise ValueError('completed native archive and private OS namespace required')
if tools.sha(root/'runtime/aarch64-unknown-dross/release/libdross_c_runtime.a')!=r['runtime_archive_sha256']:raise ValueError('changed qualified C runtime')
watches=[a.record.resolve()]
for entry in r['sources']:
 for name,expected in {**entry.get('patches',{}),**entry.get('native_files',{})}.items():
  path=REPO/name
  if tools.sha(path)!=expected:raise ValueError('changed native source/patch '+name)
  watches.append(path)
for name,expected in r['libraries'].items():
 path=root/'build-turnip'/name
 if tools.archive_identity(path,root)!=expected:raise ValueError('changed Mesa archive '+name)
 watches.extend([path,*[root/n for n in expected['thin_members']]])
for name,expected in r['drm_libraries'].items():
 if tools.archive_identity(root/name,root)!=expected:raise ValueError('changed staged dependency '+name)
 watches.append(root/name)
for name,key in [('cxx/libnativecxx.a','cxx_archive')]:
 if tools.archive_identity(root/name,root)!=r[key]:raise ValueError('changed C++ runtime')
 watches.append(root/name)
if tools.archive_identity(root/'native-io/libturnip_io.a',root)!=r['native_io']['archive']:raise ValueError('changed native I/O authority boundary')
io_source=REPO/'driver/adreno630/mesa/denied_io.c'
if tools.sha(io_source)!=r['native_io']['source_sha256']:raise ValueError('changed native I/O source')
if tools.sha(root/'turnip-symbols.map')!=r['namespace']['generated_sha256']or tools.sha(HERE.parent/'native-gpu/symbols.map')!=r['namespace']['canonical_sha256']:raise ValueError('changed GPU namespace')
watches.extend([root/'native-io/libturnip_io.a',io_source,root/'turnip-symbols.map'])
# Reconstruct the actual shared-ICD object boundary, avoiding Meson's flattened
# static ICD duplicating normal IR3/ISA dependencies under whole-archive.
aggregate=root/'build-turnip/src/freedreno/vulkan/libvulkan_freedreno.a';objects=sorted(aggregate.with_name(aggregate.name+'.p').glob('*.o'))
if not objects:raise ValueError('missing actual driver object cohort')
out.mkdir(parents=True,exist_ok=True);members={}
for obj in objects:
 b=subprocess.check_output(['zig','ar','p',str(aggregate),obj.name]);digest=hashlib.sha256(b).hexdigest()
 if tools.sha(obj)!=digest:raise ValueError('object differs from qualified ICD '+obj.name)
 members[obj.name]=digest;watches.append(obj)
driver=out/'libtu_native_objects.a';driver.unlink(missing_ok=True);subprocess.run(['zig','ar','rcs',str(driver),*[str(o)for o in objects]],check=True)
whole={'libvulkan_lite_runtime.a','libvulkan_runtime.a','libvulkan_instance.a'};exclude=whole|{'libvulkan_freedreno.a','libvulkan_lite_instance.a'}
libraries=[(driver,True)]+[(root/'build-turnip'/name,Path(name).name in whole)for name in r['libraries']if Path(name).name not in {'libvulkan_freedreno.a','libvulkan_lite_instance.a'}]
libraries += [(root/n,False)for n in r['drm_libraries']]+[(root/'native-io/libturnip_io.a',False),(root/'cxx/libnativecxx.a',False)]
# The real Rust dross-c-runtime/std dependency supplies the canonical native C
# runtime. Never additionally link the standalone qualification staticlib.
names=set()
for path,whole_archive in libraries:
 name=path.stem.removeprefix('lib')
 if name in names:raise ValueError('ambiguous native archive '+name)
 names.add(name)
 for value in [str(path),name]:
  if any(c in value for c in ['\r','\n','\0']):raise ValueError('invalid Cargo path')
 print('cargo:rustc-link-search=native='+str(path.parent))
 print('cargo:rustc-link-lib=static:'+('+whole-archive,'if whole_archive else'')+'-bundle='+name)
for path in sorted(set(watches)):print('cargo:rerun-if-changed='+str(path))
(out/'turnip-link-plan.json').write_text(json.dumps({'hardware_operations':0,'record_sha256':tools.sha(a.record),'qualified_driver_members':members,'libraries':[{'path':str(p),'whole':w,'sha256':tools.sha(p)}for p,w in libraries],'canonical_runtime':'Rust dross-c-runtime/std dependency'},indent=2)+'\n')
