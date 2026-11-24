#!/usr/bin/env python3
"""Build pinned ANGLE validation and its native Dross OpenGL display backend."""
import argparse, concurrent.futures, hashlib, importlib.util, json, os, re, subprocess, sys, tarfile
from pathlib import Path
HERE=Path(__file__).resolve().parent
ROOT=HERE.parent
SDK=ROOT.parents[1]/'toolchain'
os.environ['PYTHONDONTWRITEBYTECODE']='1'
sys.dont_write_bytecode=True

def module(name,path):
    s=importlib.util.spec_from_file_location(name,path);m=importlib.util.module_from_spec(s);s.loader.exec_module(m);return m
D=module('ladybird_deps',ROOT/'dependencies.py')
W=module('ladybird_web_builder',ROOT/'web/build.py')
PINS=json.loads((ROOT/'native-deps/pins.json').read_text())
# Same authenticated Chromium zlib source as the native Skia dependency. Only
# Google's portable compression wrapper is compiled here; zlib itself is shared.
ZLIB={'url':'https://chromium.googlesource.com/chromium/src/third_party/zlib/+archive/646b7f569718921d7d4b5b8e22572ff6c76f2596.tar.gz',
      'sha256':'862c112acd8bad507a2916b960e266044454306ac50292bc34029c51a6c2428b'}

def publish(path,text):
    path.parent.mkdir(parents=True,exist_ok=True)
    if not path.exists() or path.read_text()!=text:path.write_text(text)

def replacement(text,before,after):
    if text.count(before)!=1:raise ValueError('ANGLE overlay drifted: '+before[:90])
    return text.replace(before,after)

def list_sources(file,name):
    # Select only explicitly named, unconditional upstream source lists. Never
    # evaluate GN, execute downloaded code, or infer platform lists by globbing.
    text=re.sub(r'(?m)#.*$','',file.read_text())
    match=re.search(r'(?m)^'+re.escape(name)+r'\s*=\s*([^\[]*)\[([^\]]*)\]',text)
    if not match:raise ValueError('Missing ANGLE source list '+name)
    references=match[1].strip()
    paths=[]
    if references:
        if not re.fullmatch(r'(?:[a-zA-Z_]\w*\s*\+\s*)+',references):
            raise ValueError('Nonliteral ANGLE source-list expression: '+name)
        for other in re.findall(r'[a-zA-Z_]\w*',references):paths+=list_sources(file,other)
    body=match[2]
    if re.sub(r'"[^"\n]*"|[\s,]','',body):raise ValueError('Nonliteral ANGLE source list '+name)
    paths+=re.findall(r'"([^"\n]*)"',body)
    if any(Path(p).is_absolute() or '..' in Path(p).parts for p in paths):raise ValueError('Unsafe source list')
    return paths

def prepare(out):
    pin=PINS['angle-headers'];archive=D.fetch(pin['url'],ROOT/'target/dependencies/angle-headers.tar.gz',pin['sha512'])
    with tarfile.open(archive) as t:prefix=t.getmembers()[0].name+'/'
    source=D.unpack(archive,out/'source/angle',prefix)
    for name in ['DisplayDross.h','DisplayDross.cpp','DisplayLease.h','DisplayLease.cpp']:
        publish(source/'src/libANGLE/renderer/gl/dross'/name,(HERE/'native'/name).read_text())
    publish(source/'src/common/system_utils_dross.cpp',(HERE/'native/system_utils_dross.cpp').read_text())
    p=source/'src/common/platform.h';text=p.read_text()
    text=replacement(text,'#if defined(_WIN32)','#if defined(__dross__)\n#    define ANGLE_PLATFORM_DROSS 1\n#    define ANGLE_PLATFORM_POSIX 1\n#elif defined(_WIN32)')
    publish(p,text)
    p=source/'src/libANGLE/Display.cpp';text=p.read_text()
    include='#    if defined(ANGLE_PLATFORM_WINDOWS)\n#        include "libANGLE/renderer/gl/wgl/DisplayWGL.h"'
    text=replacement(text,include,'#    if defined(ANGLE_PLATFORM_DROSS)\n#        include "libANGLE/renderer/gl/dross/DisplayDross.h"\n#    elif defined(ANGLE_PLATFORM_WINDOWS)\n#        include "libANGLE/renderer/gl/wgl/DisplayWGL.h"')
    dispatch='#    if defined(ANGLE_PLATFORM_WINDOWS)\n            impl = new rx::DisplayWGL(state);'
    if text.count(dispatch)!=2:raise ValueError('ANGLE GL display dispatch changed')
    text=text.replace(dispatch,'#    if defined(ANGLE_PLATFORM_DROSS)\n            impl = new rx::DisplayDross(state);\n            break;\n#    elif defined(ANGLE_PLATFORM_WINDOWS)\n            impl = new rx::DisplayWGL(state);')
    publish(p,text)
    revision='d9fc4a372074b1079c193c422fc4a180e79b6636'
    headers={'angle_commit.h':f'#define ANGLE_COMMIT_HASH "{revision[:12]}"\n#define ANGLE_COMMIT_HASH_SIZE 12\n#define ANGLE_COMMIT_DATE "pinned"\n#define ANGLE_REVISION 7258\n',
             'ANGLEShaderProgramVersion.h':f'#define ANGLE_PROGRAM_VERSION "{revision[:12]}"\n#define ANGLE_PROGRAM_VERSION_HASH_SIZE 12\n'}
    for name,contents in headers.items():publish(source/'src/common'/name,contents)
    zarchive=D.fetch(ZLIB['url'],ROOT/'target/dependencies/angle-zlib-wrapper.tar.gz',ZLIB['sha256'])
    zlib=D.unpack(zarchive,out/'source/zlib')
    return source,zlib

def sources(source,zlib):
    compiler=source/'src/compiler.gni';gles=source/'src/libGLESv2.gni'
    names=['angle_preprocessor_sources','angle_translator_sources','angle_translator_glsl_base_sources',
           'angle_translator_glsl_and_vulkan_base_sources','angle_translator_essl_sources',
           'angle_translator_essl_symbol_table_sources','angle_translator_glsl_sources']
    paths=[source/p for n in names for p in list_sources(compiler,n)]
    names=['libangle_common_sources','libangle_common_shader_state_sources','libangle_sources',
           'libangle_image_util_sources','libangle_gpu_info_util_sources','xxhash_sources',
           'libglesv2_entry_point_sources','libglesv2_sources','libegl_sources']
    paths += [source/p for n in names for p in list_sources(gles,n)]
    paths += [source/'src/libANGLE/renderer/gl'/p for p in list_sources(source/'src/libANGLE/renderer/gl/gl_backend.gni','gl_backend_sources')]
    paths += [source/p for p in ['src/common/angle_version_info.cpp','src/common/backtrace_utils_noop.cpp',
              'src/common/system_utils_dross.cpp','src/libANGLE/capture/FrameCapture_mock.cpp',
              'src/libANGLE/capture/serialize_mock.cpp','src/image_util/AstcDecompressorNoOp.cpp',
              'src/libANGLE/renderer/gl/dross/DisplayDross.cpp','src/libANGLE/renderer/gl/dross/DisplayLease.cpp',
              'src/common/gl_enum_utils.cpp','src/common/gl_enum_utils_autogen.cpp']]
    paths += [zlib/'google/compression_utils_portable.cc']
    result=sorted({p for p in paths if p.suffix in ['.cpp','.cc','.c']})
    for p in result:
        if not p.is_file():raise ValueError('Missing pinned ANGLE source: '+str(p))
    return result

def build(args):
    out=args.out.resolve();out.mkdir(parents=True,exist_ok=True)
    source,zlib=prepare(out)
    inputs=sources(source,zlib)
    include=[source/'include',source/'include/KHR',source/'src',source/'src/common/third_party/base',
             source/'src/common/base',source/'src/common/third_party/xxhash',zlib,zlib/'google',ROOT/'graphics/include']
    defines=['ANGLE_STANDALONE_BUILD','ANGLE_ENABLE_OPENGL','ANGLE_ENABLE_ESSL','ANGLE_ENABLE_GLSL',
             'ANGLE_USE_STATIC_THREAD_LOCAL_VARIABLES','ANGLE_CAPTURE_ENABLED=0','ANGLE_STATIC=1',
             'ANGLE_EXPORT=','ANGLE_UTIL_EXPORT=','GL_APICALL=','GL_API=','EGLAPI=',
             'LIBANGLE_IMPLEMENTATION','LIBGLESV2_IMPLEMENTATION','GL_GLES_PROTOTYPES=0','EGL_EGL_PROTOTYPES=0']
    common=['-O2','-D_GNU_SOURCE','-DNDEBUG','-fno-pic','-fno-exceptions','-frtti',*[f'-I{p}' for p in include],*[f'-D{x}' for x in defines]]
    if args.arch=='x86_64':common+=['-mno-red-zone']
    jobs=[]
    for i,path in enumerate(inputs):
        obj=out/'objects'/f'{i}-{path.stem}.o';obj.parent.mkdir(parents=True,exist_ok=True)
        command=[str(SDK/'mesa/compiler.py'),f'--dross-arch={args.arch}',*common]
        if path.suffix!='.c':command+=['--cxx','-std=c++20']
        command+=['-MMD','-MF',str(obj.with_suffix('.d')),'-c',str(path),'-o',str(obj)]
        jobs.append((command,obj,obj.with_suffix('.log')))
    (out/'compile-plan.json').write_text(json.dumps({'arch':args.arch,'angle_pin':PINS['angle-headers'],'zlib_pin':ZLIB,'commands':[j[0] for j in jobs]},indent=2)+'\n')
    print(f'ANGLE native {args.arch}: {len(jobs)} original compiler/GLES/GL source objects',flush=True)
    with concurrent.futures.ThreadPoolExecutor(args.jobs) as pool:
        list(pool.map(W.compile_one,jobs))
    archive=out/'libANGLE_dross.a';archive.unlink(missing_ok=True)
    subprocess.run(['zig','ar','rcs',str(archive),*[str(j[1]) for j in jobs]],check=True)
    record={'arch':args.arch,'source':str(source),'includes':list(map(str,include)),
            'archives':{'ANGLE':str(archive)},'libraries':[str(archive)],'angle_pin':PINS['angle-headers'],
            'zlib_pin':ZLIB,'commands':[j[0] for j in jobs],'toolchain':D.native_toolchain_identity(),
            'sha256':hashlib.sha256(archive.read_bytes()).hexdigest()}
    (out/'build.json').write_text(json.dumps(record,indent=2)+'\n')
    print(archive)

if __name__=='__main__':
    p=argparse.ArgumentParser(description=__doc__);p.add_argument('--arch',choices=['x86_64','aarch64','riscv64'],default='x86_64');p.add_argument('--out',type=Path);p.add_argument('-j','--jobs',type=int,default=8);a=p.parse_args();a.out=a.out or ROOT/'target/webgl'/a.arch;build(a)
