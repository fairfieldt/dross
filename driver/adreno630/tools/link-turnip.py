#!/usr/bin/env python3
"""Record the actual native Turnip link boundary without GPU/OS stubs."""
import argparse,importlib.util,json,os,re,shutil,subprocess,sys
from pathlib import Path
sys.dont_write_bytecode=True
REPO=Path(__file__).resolve().parents[3];PACKAGE=Path(__file__).resolve().parents[1];MESA=REPO/'dross/toolchain/mesa';sys.path.insert(0,str(MESA))
spec=importlib.util.spec_from_file_location('asahi_tools',MESA/'build-asahi.py');tools=importlib.util.module_from_spec(spec);spec.loader.exec_module(tools)
p=argparse.ArgumentParser(description=__doc__);p.add_argument('--build-root',type=Path,required=True);p.add_argument('--build-record',type=Path,required=True);p.add_argument('--out',type=Path,required=True);a=p.parse_args();root,out=a.build_root.resolve(),a.out.resolve()
if 'target'not in root.parts or 'target'in out.parts:p.error('use private target build root and new persistent evidence')
r=json.loads(a.build_record.read_text())
if not r.get('libraries'):p.error('completed archive build record required')
runtime=root/'runtime/aarch64-unknown-dross/release/libdross_c_runtime.a'
if tools.sha(runtime)!=r['runtime_archive_sha256']:p.error('runtime changed')
for name,expected in r['libraries'].items():
 if tools.archive_identity(root/'build-turnip'/name,root)!=expected:p.error('archive/member changed: '+name)
for name,expected in r['drm_libraries'].items():
 if tools.archive_identity(root/name,root)!=expected:p.error('staged archive/member changed: '+name)
if tools.archive_identity(root/'cxx/libnativecxx.a',root)!=r['cxx_archive']:p.error('C++ runtime changed')
if r.get('native_io') and tools.archive_identity(root/'native-io/libturnip_io.a',root)!=r['native_io']['archive']:p.error('native I/O capability boundary changed')
if r.get('namespace') and tools.sha(root/'turnip-symbols.map')!=r['namespace']['generated_sha256']:p.error('native GPU namespace changed')
out.mkdir(parents=True,exist_ok=False);generated=root/'carrier';generated.mkdir(exist_ok=True);obj=generated/'turnip-carrier.o';source=PACKAGE/'mesa/turnip-carrier.cc';env=dict(os.environ,PYTHONDONTWRITEBYTECODE='1')
tools.run(out,'carrier-compile',[MESA/'compiler.py','--dross-arch=aarch64','--cxx','-O2','-fno-lto','-I'+str(root/'source/mesa-26.1.6/include'),'-c',source,'-o',obj],env=env)
aggregate=root/'build-turnip/src/freedreno/vulkan/libvulkan_freedreno.a'
# Meson flattens the public static ICD, duplicating generated ISA helpers from
# normal dependencies. Reconstruct the normal shared-ICD link boundary: whole
# driver objects and Vulkan runtime, with IR3/NIR dependencies extracted once.
# Every driver object must equal the member in the hash-qualified aggregate.
objects=sorted((aggregate.parent/(aggregate.name+'.p')).glob('*.o'))
if not objects:raise ValueError('missing actual Turnip object cohort')
object_hashes={}
for driver_obj in objects:
 member=subprocess.check_output(['zig','ar','p',str(aggregate),driver_obj.name])
 if tools.sha(driver_obj)!=__import__('hashlib').sha256(member).hexdigest():raise ValueError('object differs from qualified ICD member: '+driver_obj.name)
 object_hashes[driver_obj.name]=tools.sha(driver_obj)
driver=generated/'libtu-objects.a'
tools.run(out,'driver-object-archive',['zig','ar','rcs',driver,*objects],env=env)
whole_names={'libvulkan_lite_runtime.a','libvulkan_runtime.a','libvulkan_instance.a'}
whole=[driver]+[root/'build-turnip'/n for n in r['libraries']if Path(n).name in whole_names]
exclude=whole_names|{'libvulkan_freedreno.a','libvulkan_lite_instance.a'}
libraries=[root/'build-turnip'/n for n in r['libraries']if Path(n).name not in exclude]+[root/n for n in r['drm_libraries']]+([root/'native-io/libturnip_io.a']if r.get('native_io')else[])+[root/'cxx/libnativecxx.a',runtime];exe=generated/'turnip-carrier';linker=Path(shutil.which('zig')).resolve()
command=[linker,'ld.lld','-m','aarch64elf','-static','--gc-sections','--error-limit=0','-e','dross_turnip_link_carrier',obj,'--whole-archive',*whole,'--no-whole-archive','--start-group',*libraries,'--end-group','-o',exe]
(out/'link-command.json').write_text(json.dumps([str(s)for s in command],indent=2)+'\n')
with (out/'link.log').open('w')as log:status=subprocess.run([str(s)for s in command],env=env,stdout=log,stderr=subprocess.STDOUT).returncode
text=(out/'link.log').read_text();unresolved=sorted(set(re.findall(r'undefined symbol: ([^\n]+)',text)));record={'hardware_operations':0,'bootable_application':False,'source_sha256':tools.sha(source),'archive_record_sha256':tools.sha(a.build_record),'link_exit_code':status,'unresolved_symbols':unresolved,'linker_sha256':tools.sha(linker),'qualified_driver_objects':object_hashes}
if status==0:record['executable_sha256']=tools.sha(exe)
(out/'link.json').write_text(json.dumps(record,indent=2)+'\n');print(json.dumps(record,indent=2));sys.exit(status)
