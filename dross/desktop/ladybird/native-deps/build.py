#!/usr/bin/env python3
"""Build the pinned native libraries required by Ladybird's web engine."""
import argparse
import concurrent.futures
import datetime
import gzip
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
import zipfile

HERE = Path(__file__).resolve().parent
SDK = HERE.parents[2]/'toolchain'
sys.path.insert(0, str(HERE.parent))
from dependencies import fetch, unpack, native_toolchain_identity, native_toolchain_flag, native_toolchain_hash, prepare_cmake_cache
PINS = json.loads((HERE/'pins.json').read_text())


def meson_tool():
    pin=json.loads((HERE/'tools.json').read_text())['meson']
    base=HERE.parent/'target/build-tools'
    wheel=fetch(pin['url'],base/'meson.whl',pin['sha256'])
    directory=base/'meson'
    directory.mkdir(exist_ok=True)
    with zipfile.ZipFile(wheel) as packed:
        packed.extractall(directory)
    wrapper=base/'meson-native'
    wrapper.write_text('#!/usr/bin/env python3\nimport sys\nsys.path.insert(0,'+repr(str(directory))+')\nfrom mesonbuild.mesonmain import main\nsys.exit(main())\n')
    wrapper.chmod(0o755)
    return wrapper


def run(command, cwd=None, env=None):
    print(' '.join(map(str, command)), flush=True)
    subprocess.run(list(map(str, command)), cwd=cwd, env=env, check=True)


def llvm_nm():
    sysroot = Path(subprocess.check_output(['rustc', '--print', 'sysroot'], text=True).strip())
    host = next(line.removeprefix('host: ') for line in
                subprocess.check_output(['rustc', '-vV'], text=True).splitlines() if line.startswith('host: '))
    tool = sysroot / 'lib/rustlib' / host / 'bin/llvm-nm'
    if tool.is_file():
        return str(tool)
    tool = shutil.which('llvm-nm')
    if not tool:
        raise SystemExit('install the pinned Rust llvm-tools component or put llvm-nm on PATH')
    return tool


def prepare(name, out):
    pin = PINS[name]
    archive = fetch(pin['url'], HERE.parent/'target/dependencies'/(name+'.tar.gz'), pin['sha512'])
    with tarfile.open(archive) as packed:
        prefix = packed.getmembers()[0].name+'/'
    patches=[]
    if name=='openssl':
        patches=[HERE/'openssl.patch']
    if name=='ffmpeg':
        patches=[HERE/'ffmpeg.patch']
    if name=='png':
        apng=fetch('https://downloads.sourceforge.net/project/libpng-apng/libpng16/1.6.59/libpng-1.6.59-apng.patch.gz',
                   HERE.parent/'target/dependencies/png-apng.patch.gz',
                   'a27ed2769b3c8d1703267b807663aa8e543b62355237e223d7731662034dd126951b88117c1038dc976750cf515d7e0e26e4a9278bf951f96ec4ed8f74105db7')
        patch=out/'png-apng.patch'
        patch.write_bytes(gzip.decompress(apng.read_bytes()))
        patches=[patch]
    return unpack(archive, out/'source'/name, prefix, patches)


def build(arch, out, names, jobs):
    out = Path(out).resolve()
    out.mkdir(parents=True, exist_ok=True)
    if any(name in names for name in ['dav1d','ffmpeg']):
        run(['python3',SDK/'build.py','--arch',arch,SDK/'c-runtime/Cargo.toml','--locked'])
    prefix = out/'install'
    for directory in [prefix/'include', prefix/'lib', out/'tools']:
        directory.mkdir(parents=True, exist_ok=True)
    cc, cxx, ar, ranlib = [out/'tools'/name for name in ['cc','cxx','ar','ranlib']]
    for wrapper, arguments in [(cc,[str(SDK/'mesa/compiler.py'),'--dross-arch='+arch]),
                               (cxx,[str(SDK/'mesa/compiler.py'),'--cxx','--dross-arch='+arch]),
                               (ar,['zig','ar']), (ranlib,['zig','ranlib'])]:
        wrapper.write_text('#!/usr/bin/env python3\nimport os,sys\nargs='+repr(arguments)+'+sys.argv[1:]\nos.execvp(args[0],args)\n')
        wrapper.chmod(0o755)
    pkgconfig=shutil.which('pkg-config')
    if pkgconfig:
        wrapper=out/'tools/pkg-config'
        wrapper.write_text('#!/usr/bin/env python3\nimport os,sys\n'
            'os.environ["PKG_CONFIG_LIBDIR"]='+repr(str(prefix/'lib/pkgconfig'))+'\n'
            'os.environ["PKG_CONFIG_PATH"]=""\n'
            'os.execv('+repr(pkgconfig)+', ['+repr(pkgconfig)+']+sys.argv[1:])\n')
        wrapper.chmod(0o755)
    flags = ['-O2','-D_GNU_SOURCE','-fno-pic','-ffunction-sections','-fdata-sections',native_toolchain_flag()]+(['-mno-red-zone'] if arch=='x86_64' else [])
    toolchain = out/'toolchain.cmake'
    toolchain.write_text('\n'.join([
        'set(CMAKE_SYSTEM_NAME Generic)', f'set(CMAKE_SYSTEM_PROCESSOR {arch})',
        f'set(CMAKE_C_COMPILER "{cc}")', f'set(CMAKE_CXX_COMPILER "{cxx}")', f'set(CMAKE_AR "{ar}")',
        f'set(CMAKE_RANLIB "{ranlib}" CACHE FILEPATH "Native ELF ranlib" FORCE)',
        'set(CMAKE_TRY_COMPILE_TARGET_TYPE STATIC_LIBRARY)',
        'set(CMAKE_C_FLAGS "'+' '.join(flags)+'" CACHE STRING "Native C flags" FORCE)',
        'set(CMAKE_CXX_FLAGS "'+' '.join(flags+['-fno-exceptions','-frtti'])+'" CACHE STRING "Native C++ flags" FORCE)',
        f'set(CMAKE_FIND_ROOT_PATH "{prefix}")', 'set(CMAKE_FIND_ROOT_PATH_MODE_PROGRAM NEVER)',
        'set(CMAKE_FIND_ROOT_PATH_MODE_LIBRARY ONLY)', 'set(CMAKE_FIND_ROOT_PATH_MODE_INCLUDE ONLY)',
        'set(CMAKE_FIND_ROOT_PATH_MODE_PACKAGE ONLY)',
    ])+'\n')
    with concurrent.futures.ThreadPoolExecutor(min(jobs,4)) as pool:
        sources = dict(zip(names, pool.map(lambda name: prepare(name,out), names)))
    commands=[]
    def make_identity(directory, configuration):
        stamp=directory/'native-compile-identity.json'
        key={'toolchain':native_toolchain_hash(),'configuration':list(map(str,configuration))}
        if not stamp.exists() or json.loads(stamp.read_text())!=key:
            # Make does not compare compile commands. Remove only objects: keep
            # all configuration, logs and installed archives until rebuilt.
            for obj in directory.rglob('*.o'):
                if obj.is_file() and not obj.is_symlink():obj.unlink()
        return stamp,key
    def compile_archive(name, sources, includes=(), definitions=(), cplusplus=False):
        objdir=out/'objects'/name
        objdir.mkdir(parents=True,exist_ok=True)
        objects=[]
        for index, source in enumerate(sources):
            obj=objdir/(str(index)+'-'+source.stem+'.o')
            objects.append(obj)
            command=[cxx if cplusplus else cc,*flags,*(['-std=c++23','-fno-exceptions','-frtti'] if cplusplus else []),
                     *['-I'+str(path) for path in includes],*['-D'+definition for definition in definitions],'-c',source,'-o',obj]
            commands.append(command)
        with concurrent.futures.ThreadPoolExecutor(jobs) as pool:
            list(pool.map(run,commands[-len(sources):]))
        archive=prefix/'lib'/('lib'+name+'.a')
        archive.unlink(missing_ok=True)
        run([ar,'crs',archive,*objects])
    def cmake(name, options, targets):
        directory=out/'build'/name
        fresh,stamp,key=prepare_cmake_cache(directory)
        run(['cmake',*fresh,'-G','Ninja','-S',sources[name],'-B',directory,'-DCMAKE_TOOLCHAIN_FILE='+str(toolchain),
             '-DCMAKE_RANLIB:FILEPATH='+str(ranlib),
             '-DCMAKE_BUILD_TYPE=Release','-DCMAKE_INSTALL_PREFIX='+str(prefix),*options])
        stamp.write_text(json.dumps(key,indent=2)+'\n')
        run(['cmake','--build',directory,'-j',jobs,'--target',*targets])
        return directory
    def package(name, version, libs, include_suffix=''):
        directory=prefix/'lib/pkgconfig'
        directory.mkdir(exist_ok=True)
        (directory/(name+'.pc')).write_text(f'prefix={prefix}\nlibdir=${{prefix}}/lib\nincludedir=${{prefix}}/include\n'
            f'Name: {name}\nDescription: Native {name}\nVersion: {version}\nLibs: -L${{libdir}} '+libs+'\nCflags: -I${includedir}'+include_suffix+'\n')
    for name in names:
        source=sources[name]
        if name=='brotli':
            includes=[source/'c/include']
            for component in ['common','dec','enc']:
                compile_archive('brotli'+{'common':'common','dec':'dec','enc':'enc'}[component],sorted((source/'c'/component).glob('*.c')),includes)
            shutil.copytree(source/'c/include',prefix/'include',dirs_exist_ok=True)
        elif name=='woff2':
            common=['table_tags.cc','variable_length.cc','woff2_common.cc']
            compile_archive('woff2common',[source/'src'/s for s in common],[source/'include',prefix/'include'],cplusplus=True)
            compile_archive('woff2dec',[source/'src'/s for s in ['woff2_dec.cc','woff2_out.cc']],[source/'include',prefix/'include'],cplusplus=True)
            shutil.copytree(source/'include',prefix/'include',dirs_exist_ok=True)
        elif name=='harfbuzz':
            icu=HERE.parent/'target/unicode'/arch/'icu/source'
            freetype=HERE.parent/'target/skia'/('skia-e7c90ecca9444fe09598f1630ab7cee2c0ee027a')/'third_party/externals/freetype/include'
            compile_archive('harfbuzz',[source/'src/harfbuzz.cc',source/'src/hb-icu.cc'],
                            [source/'src',icu/'common',icu/'i18n',freetype],['HAVE_ICU=1','HAVE_FREETYPE=1','HAVE_PTHREAD=1','U_STATIC_IMPLEMENTATION'],True)
            (prefix/'include/harfbuzz').mkdir(exist_ok=True)
            for header in (source/'src').glob('*.h'): shutil.copy2(header,prefix/'include/harfbuzz'/header.name)
        elif name=='simdjson':
            compile_archive('simdjson',[source/'singleheader/simdjson.cpp'],[source/'singleheader'],['SIMDJSON_EXCEPTIONS=0','SIMDJSON_IMPLEMENTATION_ICELAKE=0'],True)
            shutil.copy2(source/'singleheader/simdjson.h',prefix/'include/simdjson.h')
        elif name=='zlib':
            directory=cmake(name,['-DZLIB_BUILD_TESTING=OFF','-DZLIB_BUILD_SHARED=OFF','-DZLIB_BUILD_STATIC=ON'],['zlibstatic'])
            shutil.copy2(directory/'libz.a',prefix/'lib/libz.a')
            for header in ['zlib.h','zconf.h']:
                candidate=directory/header if (directory/header).exists() else source/header
                shutil.copy2(candidate,prefix/'include'/header)
        elif name=='jpeg':
            directory=cmake(name,['-DENABLE_SHARED=OFF','-DENABLE_STATIC=ON','-DWITH_TURBOJPEG=OFF','-DWITH_SIMD=OFF'],['jpeg-static'])
            shutil.copy2(directory/'libjpeg.a',prefix/'lib/libjpeg.a')
            for header in ['jpeglib.h','jerror.h','jmorecfg.h','jconfig.h']:
                shutil.copy2(directory/header if (directory/header).exists() else source/'src'/header,prefix/'include'/header)
        elif name=='png':
            shutil.copy2(source/'scripts/pnglibconf.h.prebuilt',source/'pnglibconf.h')
            compile_archive('png',[source/(stem+'.c') for stem in ['png','pngerror','pngget','pngmem','pngpread','pngread','pngrio',
                            'pngrtran','pngrutil','pngset','pngtrans','pngwio','pngwrite','pngwtran','pngwutil']],
                            [source,prefix/'include'],['PNG_ARM_NEON_OPT=0','PNG_INTEL_SSE_OPT=0'])
            for header in ['png.h','pngconf.h','pnglibconf.h']: shutil.copy2(source/header,prefix/'include'/header)
        elif name=='zstd':
            files=[]
            for directory in ['common','compress','decompress','dictBuilder']: files+=sorted((source/'lib'/directory).glob('*.c'))
            compile_archive('zstd',files,[source/'lib',source/'lib/common'],['ZSTD_MULTITHREAD','ZSTD_DISABLE_ASM=1'])
            for header in ['zstd.h','zdict.h','zstd_errors.h']: shutil.copy2(source/'lib'/header,prefix/'include'/header)
        elif name=='openssl':
            shutil.copy2(HERE/'openssl.conf',source/'Configurations/99-dross.conf')
            shutil.copy2(HERE/'openssl-directory.c',source/'crypto/LPdir_dross.c')
            directory=out/'build/openssl'
            directory.mkdir(parents=True,exist_ok=True)
            env=dict(os.environ,CC=str(cc),AR=str(ar),RANLIB=str(ranlib))
            configuration=['perl',source/'Configure','dross-native','no-shared','no-asm','no-dso','no-module','no-engine',
                 'no-ui-console','no-stdio','no-sock','no-posix-io','no-async','no-secure-memory','no-tests','no-apps',
                 '--with-rand-seed=getrandom','--prefix='+str(prefix),native_toolchain_flag()]
            stamp,key=make_identity(directory,configuration)
            run(configuration,cwd=directory,env=env)
            run(['make','-j'+str(jobs),'build_libs'],cwd=directory,env=env)
            stamp.write_text(json.dumps(key,indent=2)+'\n')
            for name in ['crypto','ssl']: shutil.copy2(directory/('lib'+name+'.a'),prefix/'lib'/('lib'+name+'.a'))
            shutil.copytree(source/'include/openssl',prefix/'include/openssl',dirs_exist_ok=True)
            shutil.copytree(directory/'include/openssl',prefix/'include/openssl',dirs_exist_ok=True)
        elif name=='psl':
            data=fetch('https://raw.githubusercontent.com/publicsuffix/list/bfd12e081959c7ae143c05eb99c95513686f90f4/public_suffix_list.dat',
                       HERE.parent/'target/dependencies/public_suffix_list.dat',
                       '5db12194e4a25bd02b80add28dbdcaa5da7adfda7ff9933098dfbabb815d8058cef6608fa5337fd9af037e28205d9edb4c00b7abce3975316f095efd5d256866')
            shutil.copyfile(data,source/'public_suffix_list.dat')
            # Preserve the pinned list commit's timestamp, not download time.
            epoch=datetime.datetime.fromisoformat('2026-11-15T20:20:42+00:00').timestamp()
            os.utime(source/'public_suffix_list.dat',(epoch,epoch))
            run(['python3','src/psl-make-dafsa','--output-format=cxx+','public_suffix_list.dat','suffixes_dafsa.h'],cwd=source)
            header=(source/'include/libpsl.h.in').read_text()
            for key,value in {'COPYRIGHT_YEAR':'2026','LIBPSL_VERSION':'0.23.3','LIBPSL_VERSION_MAJOR':'0',
                              'LIBPSL_VERSION_MINOR':'23','LIBPSL_VERSION_PATCH':'3','LIBPSL_VERSION_NUMBER':'0x001703'}.items():
                header=header.replace('@'+key+'@',value)
            (source/'libpsl.h').write_text(header)
            icu=HERE.parent/'target/unicode'/arch/'icu/source'
            compile_archive('psl',[source/'src/psl.c',source/'src/lookup_string_in_fixed_set.c'],[source,icu/'common'],
                            ['WITH_LIBICU','ENABLE_BUILTIN','U_STATIC_IMPLEMENTATION','PSL_STATIC','BUILDING_PSL','PACKAGE_VERSION="0.23.3"'])
            shutil.copy2(source/'libpsl.h',prefix/'include/libpsl.h')
        elif name=='wuffs':
            (prefix/'include/wuffs').mkdir(exist_ok=True)
            shutil.copy2(source/'release/c/wuffs-v0.3.c',prefix/'include/wuffs/wuffs-v0.3.c')
        elif name=='angle-headers':
            for directory in ['EGL','GLES2','GLES3','KHR']:
                shutil.copytree(source/'include'/directory,prefix/'include'/directory,dirs_exist_ok=True)
        elif name=='webp':
            options=['-DBUILD_SHARED_LIBS=OFF','-DWEBP_ENABLE_SIMD=ON','-DWEBP_BUILD_LIBWEBPMUX=ON']
            options+=['-DWEBP_BUILD_'+option+'=OFF' for option in ['ANIM_UTILS','CWEBP','DWEBP','GIF2WEBP','IMG2WEBP','VWEBP','WEBPINFO','WEBPMUX','EXTRAS']]
            directory=cmake(name,options,['webp','webpdecoder','webpdemux','libwebpmux'])
            for library in ['webp','webpdecoder','webpdemux','webpmux','sharpyuv']:
                archive=next(directory.rglob('lib'+library+'.a'))
                shutil.copy2(archive,prefix/'lib'/archive.name)
            shutil.copytree(source/'src/webp',prefix/'include/webp',dirs_exist_ok=True)
        elif name=='opus':
            directory=cmake(name,['-DOPUS_BUILD_TESTING=OFF','-DOPUS_BUILD_PROGRAMS=OFF','-DOPUS_INSTALL_PKG_CONFIG_MODULE=ON',
                                  '-DOPUS_STACK_PROTECTOR=OFF','-DOPUS_CUSTOM_MODES=ON','-DOPUS_DISABLE_INTRINSICS=ON'],['opus'])
            shutil.copy2(next(directory.rglob('libopus.a')),prefix/'lib/libopus.a')
            shutil.copytree(source/'include',prefix/'include/opus',dirs_exist_ok=True)
            package('opus',PINS[name]['version'],'-lopus','/opus')
        elif name=='dav1d':
            meson=meson_tool()
            cross=out/'dav1d-cross.ini'
            cross.write_text('[binaries]\nc = '+repr(str(cc))+'\nar = '+repr(str(ar))+'\n'
                "[host_machine]\nsystem = 'dross'\ncpu_family = "+repr(arch)+'\ncpu = '+repr(arch)+"\nendian = 'little'\n"
                '[properties]\nneeds_exe_wrapper = true\n[built-in options]\nc_args = '+repr(flags)+'\n')
            directory=out/'build/dav1d'
            reconfigure=['--reconfigure'] if (directory/'meson-private/coredata.dat').exists() else []
            run([meson,'setup',*reconfigure,directory,source,'--cross-file',cross,'--prefix',prefix,'--libdir','lib','--default-library','static',
                 '--buildtype','release','-Dc_args='+repr(flags),'-Denable_asm=false','-Denable_tools=false','-Denable_tests=false','-Denable_examples=false'])
            run(['ninja','-C',directory,'-j',jobs])
            run([meson,'install','-C',directory,'--no-rebuild'])
        elif name=='avif':
            dav1d=prefix/'lib/pkgconfig/dav1d.pc'
            if not dav1d.exists(): raise SystemExit('build native dav1d before libavif')
            directory=cmake(name,['-DBUILD_SHARED_LIBS=OFF','-DAVIF_CODEC_DAV1D=SYSTEM','-DAVIF_LIBYUV=OFF',
                                  '-DAVIF_BUILD_APPS=OFF','-DAVIF_BUILD_TESTS=OFF',
                                  '-DPKG_CONFIG_EXECUTABLE='+str(out/'tools/pkg-config')],['avif_static'])
            shutil.copy2(next(directory.rglob('libavif.a')),prefix/'lib/libavif.a')
            shutil.copytree(source/'include',prefix/'include',dirs_exist_ok=True)
        elif name=='ffmpeg':
            directory=out/'build/ffmpeg'
            directory.mkdir(parents=True,exist_ok=True)
            nm=llvm_nm()
            options=['--enable-cross-compile','--target-os=none','--arch='+arch,'--cc='+str(cc),'--cxx='+str(cxx),
                     '--ld='+str(cc),'--ar='+str(ar),'--ranlib='+str(ranlib),'--nm='+nm,
                     '--pkg-config='+str(out/'tools/pkg-config'),'--pkg-config-flags=--static',
                     '--prefix='+str(prefix),'--extra-cflags='+' '.join(flags+['-I'+str(prefix/'include')]),
                     '--extra-ldflags=-L'+str(prefix/'lib'),'--disable-everything','--disable-network',
                     '--disable-autodetect','--disable-programs','--disable-doc','--disable-shared','--enable-static',
                     '--disable-avformat','--disable-avdevice','--disable-avfilter','--disable-swscale',
                     '--enable-avcodec','--enable-avutil','--enable-swresample','--disable-asm',
                     '--enable-pthreads','--enable-libdav1d','--enable-libopus','--enable-zlib',
                     '--enable-decoder=vp8,vp9,libdav1d,theora,vorbis,opus,flac,mp3float,pcm_u8,pcm_s16le,pcm_s24le,pcm_s32le,pcm_f32le,pcm_alaw,pcm_mulaw',
                     '--enable-parser=vp8,vp9,av1,mpegaudio','--enable-encoder=libopus']
            stamp,key=make_identity(directory,[source/'configure',*options])
            run([source/'configure',*options],cwd=directory)
            run(['make','-j'+str(jobs)],cwd=directory)
            stamp.write_text(json.dumps(key,indent=2)+'\n')
            run(['make','install-libs','install-headers'],cwd=directory)
        else:
            raise SystemExit(f'{name}: native build integration pending')
    previous=json.loads((out/'build.json').read_text()) if (out/'build.json').exists() else {}
    manifest={'arch':arch,'prefix':str(prefix),'includes':[str(prefix/'include')],'toolchain':native_toolchain_identity(),
              'sources':{k:str(v) for k,v in sources.items()},'pins':{k:PINS[k] for k in names},
              'archives':{p.stem.removeprefix('lib'):str(p) for p in (prefix/'lib').glob('*.a')},
              'commands':[[str(x) for x in command] for command in commands]}
    manifest['include_dirs']=manifest['includes']
    manifest['libraries']=list(manifest['archives'].values())
    for key in ['sources','pins']:
        manifest[key]={**previous.get(key,{}),**manifest[key]}
    manifest['commands']=previous.get('commands',[])+manifest['commands']
    (out/'build.json').write_text(json.dumps(manifest,indent=2)+'\n')
    return manifest


if __name__=='__main__':
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--arch',choices=['x86_64','aarch64','riscv64'],default='x86_64')
    parser.add_argument('--out',type=Path)
    parser.add_argument('--libraries',nargs='+',choices=list(PINS),default=['brotli','woff2','harfbuzz','simdjson','zlib','jpeg','png','zstd','psl','openssl','angle-headers','wuffs','webp','opus','dav1d','avif','ffmpeg'])
    parser.add_argument('-j','--jobs',type=int,default=4)
    args=parser.parse_args()
    build(args.arch,args.out or HERE.parent/'target/native-deps'/args.arch,args.libraries,args.jobs)
