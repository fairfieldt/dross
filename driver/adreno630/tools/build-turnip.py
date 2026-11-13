#!/usr/bin/env python3
"""Build a CPU-only native AArch64 Turnip/IR3 archive and audit its OS boundary.

Uses private SDK/build state and the native tu_knl transport. Archive/link
qualification performs no hardware operations; only the actual Rust CP owner
can admit a device or complete GPU work.
"""
import argparse,hashlib,importlib.util,json,os,re,shutil,subprocess,sys,tarfile,urllib.request
from pathlib import Path
sys.dont_write_bytecode=True
REPO=Path(__file__).resolve().parents[3];PACKAGE=Path(__file__).resolve().parents[1];SDK=REPO/'dross/toolchain';MESA=SDK/'mesa'
sys.path.insert(0,str(MESA))
spec=importlib.util.spec_from_file_location('asahi_tools',MESA/'build-asahi.py');tools=importlib.util.module_from_spec(spec);spec.loader.exec_module(tools)
def load(name,path):
 spec=importlib.util.spec_from_file_location(name,path);m=importlib.util.module_from_spec(spec);spec.loader.exec_module(m);return m
INPUTS=[*[(n,'tar.xz',u,h)for n,u,h in tools.PACKAGES],('glslang-16.6.0','tar.gz','https://codeload.github.com/KhronosGroup/glslang/tar.gz/refs/tags/16.6.0','9c09b901149c729df745057dafa815278aaa101b84d2b6e14f16a42de52f97f2'),('zlib-1.3.1','tar.gz','https://zlib.net/fossils/zlib-1.3.1.tar.gz','9a93b2b7dfdac77ceba5a558a580e74667dd6fede4585b91eefb60f03b72df23')]
def sources(root,out):
 records=[]
 for name,extension,url,expected in INPUTS:
  archive=root/(name+'.'+extension)
  if not archive.exists():urllib.request.urlretrieve(url,archive)
  if tools.sha(archive)!=expected:raise ValueError('archive hash: '+name)
  patches=[]
  if name.startswith('mesa'):patches=[MESA/'patches/mesa-26.1.6.patch',SDK/'gl/patches/native-platform.patch',PACKAGE/'mesa/mesa-26.1.6-turnip-native.patch']
  elif name.startswith('libdrm'):patches=[MESA/'patches/libdrm-2.4.131.patch']
  native_files=[PACKAGE/'mesa'/n for n in ['tu_knl_dross.cc','tu_native_owner.h']] if name.startswith('mesa') else []
  identity={'url':url,'sha256':expected,'patches':{str(p.relative_to(REPO)):tools.sha(p)for p in patches},'native_files':{str(p.relative_to(REPO)):tools.sha(p)for p in native_files}}
  directory=root/'source'/name;stamp=directory.with_suffix('.inputs.json')
  if not stamp.exists() or json.loads(stamp.read_text())!=identity:
   if directory.exists():shutil.rmtree(directory)
   with tarfile.open(archive)as packed:packed.extractall(directory.parent,filter='data')
   for i,p in enumerate(patches):tools.run(out,name+'-patch-'+str(i),['patch','--fuzz=0','--no-backup-if-mismatch','-p1','-i',p],cwd=directory)
   for p in native_files:shutil.copyfile(p,directory/'src/freedreno/vulkan'/p.name)
   stamp.write_text(json.dumps(identity,indent=2)+'\n')
  records.append(identity)
 return records

def main():
 parser=argparse.ArgumentParser(description=__doc__);parser.add_argument('--build-root',type=Path,required=True);parser.add_argument('--out',type=Path,required=True);parser.add_argument('--jobs',type=int,default=4)
 # llvm-objcopy/llvm-nm for the namespace rewrite: Homebrew's LLVM 20 on the Mac, the distribution's on a Linux build host.
 parser.add_argument('--objcopy',type=Path,default=next((p for p in [Path('/opt/homebrew/opt/llvm@20/bin/llvm-objcopy'),Path('/usr/bin/llvm-objcopy')]if p.exists()),None));args=parser.parse_args()
 root,out=args.build_root.resolve(),args.out.resolve()
 if 'target' not in root.parts or 'target' in out.parts or args.jobs<1:parser.error('private target build root, persistent new evidence and positive jobs required')
 root.mkdir(parents=True,exist_ok=True);out.mkdir(parents=True,exist_ok=False);record={'hardware_operations':0,'bootable_application':False,'transport':'native tu_knl over actual CP owner; archive build supplies no GPU owner or completion'}
 try:
  record['sources']=sources(root,out)
  prepare=load('dross_private_prepare',SDK/'prepare.py');prepare.OUT=root/'sdk';prepare.OUT.mkdir(exist_ok=True);library=prepare.prepare()
  env=dict(os.environ,RUSTC_BOOTSTRAP='1',__CARGO_TESTS_ONLY_SRC_ROOT=str(library),CARGO_TARGET_DIR=str(root/'runtime'),RUSTFLAGS='-C link-arg=-T'+str(REPO/'dross/user/user.ld'))
  tools.run(out,'runtime-build',['cargo','build','--locked','--release','--manifest-path',SDK/'c-runtime/Cargo.toml','--target',prepare.OUT/'aarch64-unknown-dross.json','-Zjson-target-spec','-Zbuild-std=std,panic_abort','-Zbuild-std-features=compiler-builtins-mem'],env=env)
  runtime=root/'runtime/aarch64-unknown-dross/release/libdross_c_runtime.a';record['runtime_archive_sha256']=tools.sha(runtime)
  venv=root/'venv'
  if not (venv/'bin/python').exists():tools.run(out,'host-venv',[sys.executable,'-m','venv',venv])
  tools.run(out,'host-packages',[venv/'bin/pip','install',*tools.PYTHON_PACKAGES])
  glslang=root/'glslang';tools.run(out,'glslang-configure',['cmake','-S',root/'source/glslang-16.6.0','-B',glslang,'-G','Ninja','-DCMAKE_BUILD_TYPE=Release','-DENABLE_OPT=OFF','-DENABLE_GLSLANG_BINARIES=ON','-DBUILD_TESTING=OFF'])
  tools.run(out,'glslang-build',['cmake','--build',glslang,'-j',args.jobs]);bins=root/'bin';bins.mkdir(exist_ok=True)
  for name in ['glslang','glslangValidator']:
   link=bins/name;link.unlink(missing_ok=True);link.symlink_to(glslang/'StandAlone/glslang')
  env=tools.host_environment(root);env['PATH']=str(bins)+':'+str(venv/'bin')+':'+env['PATH'];record['glslang_sha256']=tools.sha(glslang/'StandAlone/glslang')
  objcopy=tools.objcopy_tool(args.objcopy);canonical_mapping=SDK/'native-gpu/symbols.map';mapping=root/'turnip-symbols.map';mapping.write_text(canonical_mapping.read_text()+'fileno dross_gpu_fileno\nisatty dross_gpu_isatty\nreaddir dross_gpu_readdir\n');compiler=MESA/'compiler.py';command=[str(compiler),'--dross-arch=aarch64','--dross-runtime-archive='+str(runtime),'--dross-gpu-namespace='+str(mapping),'--dross-gpu-objcopy='+str(objcopy)]
  record['namespace']={'canonical_sha256':tools.sha(canonical_mapping),'generated_sha256':tools.sha(mapping)}
  identity=hashlib.sha256(json.dumps({'sources':record['sources'],'runtime':tools.sha(runtime),'compiler':tools.sha(compiler),'namespace':tools.sha(mapping)},sort_keys=True).encode()).hexdigest();record['native_build_identity']=identity
  cross=root/'cross.ini';cross.write_text(f'''[binaries]
c = {command!r}
cpp = {[*command,'--cxx']!r}
ar = ['{shutil.which('zig')}', 'ar']
strip = ['{objcopy}']
pkg-config = ['pkg-config']
[host_machine]
system = 'dross'
cpu_family = 'aarch64'
cpu = 'aarch64'
endian = 'little'
[properties]
needs_exe_wrapper = true
[built-in options]
c_args = ['-D_GNU_SOURCE', '-fno-lto', '-DTU_NATIVE_BUILD_ID="{identity}"']
cpp_args = ['-D_GNU_SOURCE', '-fno-lto', '-fno-exceptions', '-fno-rtti', '-DTU_NATIVE_BUILD_ID="{identity}"']
default_library = 'static'
''')
  # Freedreno's RD output header requires real zlib even with shader cache
  # disabled. Use the exact source hash pinned by Mesa's own zlib.wrap.
  zsrc=root/'source/zlib-1.3.1';zout=root/'zlib';zout.mkdir(exist_ok=True)
  objects=[]
  for name in ['adler32','compress','crc32','deflate','gzclose','gzlib','gzread','gzwrite','infback','inffast','inflate','inftrees','trees','uncompr','zutil']:
   obj=zout/(name+'.o');tools.run(out,'zlib-'+name,[*command,'-O2','-D_GNU_SOURCE','-DHAVE_UNISTD_H=1','-I'+str(zsrc),'-c',zsrc/(name+'.c'),'-o',obj],env=env);objects.append(obj)
  stage=root/'stage/usr';(stage/'include').mkdir(parents=True,exist_ok=True);(stage/'lib/pkgconfig').mkdir(parents=True,exist_ok=True)
  for name in ['zlib.h','zconf.h']:shutil.copyfile(zsrc/name,stage/'include'/name)
  tools.run(out,'zlib-archive',['zig','ar','rcs',stage/'lib/libz.a',*objects],env=env)
  (stage/'lib/pkgconfig/zlib.pc').write_text('prefix=/usr\nlibdir=${prefix}/lib\nincludedir=${prefix}/include\nName: zlib\nDescription: zlib\nVersion: 1.3.1\nLibs: -L${libdir} -lz\nCflags: -I${includedir}\n')
  env.update(PKG_CONFIG_PATH='',PKG_CONFIG_LIBDIR=str(root/'stage/usr/lib/pkgconfig'),PKG_CONFIG_SYSROOT_DIR=str(root/'stage'));meson=venv/'bin/meson'
  options=[f'{driver}=disabled'for driver in ['intel','radeon','amdgpu','nouveau','vmwgfx','omap','exynos','freedreno','tegra','vc4','etnaviv','cairo-tests','man-pages','valgrind']]+['freedreno-kgsl=false','install-test-programs=false','udev=false','tests=false','b_lto=false']
  drm=root/'build-drm';tools.invalidate(drm,{'cross':tools.sha(cross),'source':record['sources'][1],'options':options});tools.configure(out,'drm-configure',meson,drm,root/'source/libdrm-2.4.131',options,env,cross);tools.run(out,'drm-build',['ninja','-j',args.jobs,'-C',drm],env=env);tools.run(out,'drm-install',[meson,'install','-C',drm,'--destdir',root/'stage'],env=env)
  tools.run(out,'cxx-build',[sys.executable,MESA/'build-cxx.py','--arch','aarch64','--out-dir',root/'cxx'],env=env)
  # Explicit capability denials are separate from GPU submission. Compile
  # without namespace rewriting so real native fgets/getline remain C streams.
  io_root=root/'native-io';io_root.mkdir(exist_ok=True);io_source=PACKAGE/'mesa/denied_io.c'
  tools.run(out,'native-io-compile',[compiler,'--dross-arch=aarch64','-O2','-D_GNU_SOURCE','-Wall','-Wextra','-Werror','-c',io_source,'-o',io_root/'denied_io.o'],env=env)
  tools.run(out,'native-io-archive',['zig','ar','rcs',io_root/'libturnip_io.a',io_root/'denied_io.o'],env=env)
  record['native_io']={'source_sha256':tools.sha(io_source),'archive':tools.archive_identity(io_root/'libturnip_io.a',root)}
  options=[*[o for o in tools.BASE_OPTIONS if o!='zlib=disabled'],'zlib=enabled','vulkan-drivers=freedreno','freedreno-kmds=msm','tools=[]','llvm=disabled','mesa-clc=auto','precomp-compiler=auto'];build=root/'build-turnip'
  # Meson caches compiler arrays on first setup; --reconfigure does not adopt
  # changed cross-file compiler/namespace arguments. A new identity needs a
  # fresh build directory, otherwise the namespace audit detects stale objects.
  tools.invalidate(build,{'cross':tools.sha(cross),'source':record['sources'][0],'cxx':tools.sha(root/'cxx/libnativecxx.a'),'options':options})
  tools.configure(out,'turnip-configure',meson,build,root/'source/mesa-26.1.6',options+['wrap_mode=nofallback'],env,cross)
  graph=subprocess.check_output(['ninja','-C',str(build),'-t','targets','all'],text=True);targets=[]
  for line in graph.splitlines():
   target,_,rule=line.partition(': ')
   if rule in ['STATIC_LINKER','STATIC_LINKER_RSP'] and target.endswith('.a') and not target.endswith('_standalone.a') and target.startswith(('src/c11/','src/util/','src/compiler/','src/freedreno/','src/vulkan/')):targets.append(target)
  if 'src/freedreno/vulkan/libvulkan_freedreno.a'not in targets:raise ValueError('configured graph lacks real Turnip archive')
  tools.run(out,'turnip-build',['ninja','-j',args.jobs,'-C',build,*targets],env=env)
  record['libraries']={target:tools.archive_identity(build/target,root)for target in targets};record['drm_libraries']={str(p.relative_to(root)):tools.archive_identity(p,root)for p in (root/'stage/usr/lib').glob('*.a')};record['cxx_archive']=tools.archive_identity(root/'cxx/libnativecxx.a',root)
  nm=objcopy.with_name('llvm-nm');symbols=subprocess.check_output([str(nm),'--format=posix',*[str(build/t)for t in targets]],text=True);(out/'archive-symbols.txt').write_text(symbols)
  old={pair[0]for pair in tools.read_map(mapping)};leaks=sorted({line.split()[0]for line in symbols.splitlines()if len(line.split())>1 and line.split()[0]in old});record['unprefixed_gpu_os_symbols']=leaks
  if leaks:raise ValueError('unprefixed GPU OS symbols: '+str(leaks))
 finally:(out/'build.json').write_text(json.dumps(record,indent=2,sort_keys=True)+'\n')
if __name__=='__main__':main()
