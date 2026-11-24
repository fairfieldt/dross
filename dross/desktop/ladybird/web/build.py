#!/usr/bin/env python3
"""Compile the real upstream Web and graphics C++ source graph for Dross."""
import argparse, concurrent.futures, functools, hashlib, importlib.util, json, re, shutil, subprocess, sys
from pathlib import Path
HERE=Path(__file__).resolve().parent
ROOT=HERE.parent
SDK=ROOT.parents[1]/'toolchain'
spec=importlib.util.spec_from_file_location('ladybird_dependencies',ROOT/'dependencies.py')
native_dependencies=importlib.util.module_from_spec(spec);spec.loader.exec_module(native_dependencies)
LIBRARIES=['LibGfx','LibWebCommon','LibCompositing','LibWeb','LibCompress','LibWebRTCClient','LibPlatformFeatures','LibSandbox','LibDevTools','LibWebView']

def build_information(source, out):
    # The authenticated source archive is intentionally not a Git checkout.
    # Give the upstream generator its pinned revision rather than its parent's.
    sys.dont_write_bytecode=True
    spec=importlib.util.spec_from_file_location('ladybird_build_information',source/'Meta/Generators/generate-build-information.py')
    generator=importlib.util.module_from_spec(spec);spec.loader.exec_module(generator)
    revision=json.loads((ROOT/'upstream.json').read_text())['revision']
    generator.git_revision=lambda _: (revision,'modified')
    contents=generator.generate(source,out/'codegen','Clang (Dross native SDK)')
    path=out/'source/LibWebView/BuildInformation.h'
    if not path.exists() or path.read_text()!=contents:path.write_text(contents)

def headers(build, destination):
    record=json.loads(Path(build).read_text())
    for entry in record.get('build_scripts',[]):
        origin=Path(entry['out_dir']);package=entry['package_id']
        # Build-script package IDs include a path to the library's Cargo package.
        match=re.search(r'/Libraries/(Lib[^/]+)/',package)
        if not match:continue
        library=match.group(1)
        for path in origin.rglob('*'):
            if path.is_file() and path.suffix in ['.h','.inc']:
                relative=path.relative_to(origin)
                target=destination/relative if relative.parts[0]==library else destination/library/relative
                target.parent.mkdir(parents=True,exist_ok=True)
                if not target.exists() or path.read_bytes()!=target.read_bytes():shutil.copy2(path,target)

def sources(upstream, generated, library):
    cmake=(upstream/'Libraries'/library/'CMakeLists.txt').read_text()
    names=re.search(r'set\(SOURCES(.*?)\n\)',cmake,re.S).group(1).split()
    result=[generated/library/name for name in names if name.endswith('.cpp')]
    if library=='LibGfx':result.append(generated/library/'Font/SystemFontMatcherDross.cpp')
    for path in (generated/library).rglob('*.cpp'):
        if not (upstream/'Libraries'/library/path.relative_to(generated/library)).exists():result.append(path)
    # Service endpoint implementations belong to the upstream library that declares compile_ipc.
    for line in re.findall(r'^\s*compile_ipc\(.*$',cmake,re.M):
        match=re.search(r'compile_ipc\(\S+\s+([^ )]+)\)',line)
        if match:
            name=match.group(1).replace('${CMAKE_BINARY_DIR}',str(generated.parent/'codegen')).replace('${CMAKE_CURRENT_BINARY_DIR}',str(generated/library))
            path=Path(name)
            if not path.is_absolute():path=generated/library/path
            result.append(path.resolve().with_suffix('.cpp'))
    return sorted(set(result))

@functools.lru_cache(maxsize=None)
def content_hash(path, mtime):
    return hashlib.sha256(Path(path).read_bytes()).hexdigest()

def fresh(obj, command):
    signature=obj.with_suffix('.json')
    if not obj.is_file() or not signature.is_file():return False
    old=json.loads(signature.read_text())
    if old['command']!=command or old.get('toolchain')!=native_dependencies.native_toolchain_hash():return False
    for path,mtime in old['dependencies'].items():
        file=Path(path)
        if not file.exists():return False
        now=file.stat().st_mtime_ns
        if now!=mtime and old.get('hashes',{}).get(path)!=content_hash(path,now):return False
    return True

def compile_one(item):
    command,obj,log=item
    if fresh(obj,command):return
    obj.parent.mkdir(parents=True,exist_ok=True)
    with log.open('a') as stream:
        result=subprocess.run(command,stdout=stream,stderr=subprocess.STDOUT)
    if result.returncode:
        raise RuntimeError(f'{command[-3]}: {log}\n'+log.read_text()[-10000:])
    deptext=obj.with_suffix('.d').read_text().replace('\\\n',' ')
    dependencies=deptext.split(':',1)[1].split()
    mtimes={p:Path(p).stat().st_mtime_ns for p in dependencies}
    obj.with_suffix('.json').write_text(json.dumps({'command':command,'toolchain':native_dependencies.native_toolchain_hash(),'dependencies':mtimes,'hashes':{p:content_hash(p,t) for p,t in mtimes.items()}},indent=2)+'\n')

def build(args):
    source=args.source.resolve();out=args.out.resolve();generated=out/'source';out.mkdir(parents=True,exist_ok=True)
    if not (generated/'LibWeb/Bindings/Forward.h').exists():raise SystemExit('run web/generate.py for this --out first')
    gc=json.loads(args.gc_build.read_text());gc_out=args.gc_build.resolve().parent
    ipc=json.loads(args.ipc_build.read_text())
    if ipc['arch']!=args.arch:raise ValueError('Native IPC architecture mismatch')
    includes=[gc_out/'ak/source',gc_out/'source',*map(Path,ipc['includes']),*map(Path,args.include),generated,out/'codegen',out/'codegen/Services',out/'Services']
    for record in args.rust_build:headers(record,generated)
    dependencies=[ipc['archive']];definitions=["LIBJS_STATIC_DEFINE"]
    for path in args.dependency:
        record=json.loads(path.read_text());includes+=list(map(Path,record.get('include_dirs',record.get('includes',[]))))
        dependencies+=record.get('libraries',list(record.get('archives',{}).values()))
        definitions+=record.get('definitions',[])
    includes += [source/'Libraries',source/'Services',source]
    # Every static-library export macro keeps the upstream spelling; no symbols are hidden.
    for cmake in (source/'Libraries').glob('*/CMakeLists.txt'):
        library=cmake.parent.name
        match=re.search(r'ladybird_lib\('+library+r'\s+(\w+)',cmake.read_text())
        if match and not any((prefix/library/'Export.h').exists() for prefix in includes):
            directory=generated/library;directory.mkdir(exist_ok=True);(directory/'Export.h').write_text('#pragma once\n#define '+match.group(1).upper()+'_API\n')
    flags=['-std=c++23','-O2','-fno-exceptions','-frtti','-fno-pic','-fno-omit-frame-pointer','-D_GNU_SOURCE','-DNDEBUG','-Wno-user-defined-literals','-Wno-unknown-warning-option',*[f'-D{value}' for value in definitions],*[f'-I{path}' for path in includes]]
    if args.arch=='x86_64':flags+=['-mno-red-zone']
    previous=json.loads((out/'build.json').read_text()) if (out/'build.json').exists() else {}
    commands=previous.get('commands',[]);archives=previous.get('archives',{})
    for library in args.library:
        for path in (source/'Libraries'/library).rglob('*'):
            if path.is_file():
                target=generated/library/path.relative_to(source/'Libraries'/library)
                if not target.exists():
                    target.parent.mkdir(parents=True,exist_ok=True);shutil.copy2(path,target)
        if library=='LibGfx':
            matcher=generated/library/'Font/SystemFontMatcherDross.cpp'
            native=HERE/'SystemFontMatcherDross.cpp'
            if not matcher.exists() or matcher.read_bytes()!=native.read_bytes():shutil.copy2(native,matcher)
        if library=='LibWebView':
            build_information(source,out)
            spec=importlib.util.spec_from_file_location('native_downloads',ROOT/'downloads/prepare.py')
            downloads=importlib.util.module_from_spec(spec);spec.loader.exec_module(downloads)
            downloads.install(generated/library,source/'Libraries/LibWebView')
            spec=importlib.util.spec_from_file_location('native_process_monitor',ROOT/'gc/webview_process.py')
            monitor=importlib.util.module_from_spec(spec);spec.loader.exec_module(monitor)
            monitor.install(generated/library)
        jobs=[]
        for path in sources(source,generated,library):
            relative=path.relative_to(out)
            obj=out/'objects'/library/relative.with_suffix('.o');obj.parent.mkdir(parents=True,exist_ok=True)
            command=list(map(str,[SDK/'mesa/compiler.py','--cxx',f'--dross-arch={args.arch}',*flags,'-I'+str(generated/library),'-MMD','-MF',obj.with_suffix('.d'),'-c',path,'-o',obj]))
            commands.append(command);jobs.append((command,obj,obj.with_suffix('.log')))
        print(f'{library}: {len(jobs)} C++ sources',flush=True)
        pending=iter(jobs)
        with concurrent.futures.ThreadPoolExecutor(args.jobs) as executor:
            active={executor.submit(compile_one,item) for _,item in zip(range(args.jobs),pending)}
            while active:
                done,active=concurrent.futures.wait(active,return_when=concurrent.futures.FIRST_COMPLETED)
                for task in done:task.result()
                for _ in done:
                    item=next(pending,None)
                    if item:active.add(executor.submit(compile_one,item))
        archive=out/(library+'.a');archive.unlink(missing_ok=True)
        subprocess.run(['zig','ar','rcs',str(archive),*[str(item[1]) for item in jobs]],check=True)
        archives[library]=str(archive)
        (out/'build.json').write_text(json.dumps({'arch':args.arch,'source':str(source),'includes':list(map(str,includes)),'archives':archives,'dependencies':dependencies,'commands':commands,'toolchain':native_dependencies.native_toolchain_identity()},indent=2)+'\n')
if __name__=='__main__':
    p=argparse.ArgumentParser(description=__doc__);p.add_argument('--source',type=Path,required=True);p.add_argument('--out',type=Path,required=True);p.add_argument('--gc-build',type=Path,required=True);p.add_argument('--ipc-build',type=Path,required=True);p.add_argument('--arch',choices=['x86_64','aarch64','riscv64'],required=True);p.add_argument('--rust-build',type=Path,action='append',default=[]);p.add_argument('--dependency',type=Path,action='append',default=[]);p.add_argument('--include',action='append',default=[]);p.add_argument('--library',action='append',choices=LIBRARIES);p.add_argument('-j','--jobs',type=int,default=4);a=p.parse_args();a.library=a.library or LIBRARIES;build(a)
