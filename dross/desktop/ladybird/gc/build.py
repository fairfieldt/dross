#!/usr/bin/env python3
"""Compile upstream LibGC and native Core services for a Dross Rust executable."""
import argparse
import concurrent.futures
import hashlib
import importlib.util
import json
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile

sys.dont_write_bytecode = True

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[3]
SDK = ROOT/'dross/toolchain'

def load(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module

def run(command):
    print(' '.join(map(str,command)), flush=True)
    subprocess.run(list(map(str,command)), check=True)

def build(source, out, gc_header, arch='x86_64', jobs=4):
    source = load('ladybird_prepare', HERE.parent/'prepare.py').prepare(source)
    ak = load('ladybird_ak', HERE.parent/'ak/build.py')
    ak_archive = ak.build(source, out/'ak', arch, jobs)
    staging = tempfile.TemporaryDirectory(prefix='prepare-', dir=out)
    generated = Path(staging.name)
    for name in ['LibGC','LibCore','LibThreading']:
        shutil.copytree(source/'Libraries'/name, generated/name, dirs_exist_ok=True)
    for name, macro in [('LibGC','GC_API'),('LibCore','CORE_API')]:
        (generated/name/'Export.h').write_text(f'#pragma once\n#define {macro}\n')
    shutil.copy2(gc_header, generated/'LibGC/RustFFI.h')
    for name in ['EventLoopDross.h','EventLoopDross.cpp','SystemDross.cpp','FileSystemDross.cpp','ProcessDross.cpp','ProcessStatisticsDross.cpp','AnonymousBufferDross.cpp','MappingDross.cpp','MappedFileDross.cpp','DirIteratorDross.cpp','EmbeddingDross.cpp','NativeChannelStream.h','NativeChannelStream.cpp','native.h']:
        if (HERE/name).exists(): shutil.copy2(HERE/name, generated/'LibCore'/name)
    run(['patch','--batch','--fuzz=0','-p1','-d',generated,'-i',HERE/'native.patch'])
    header = generated/'LibCore/Process.h'
    text = header.read_text()
    before = '    static ErrorOr<Process> spawn(ProcessSpawnOptions const& options);'
    assert text.count(before) == 1
    header.write_text(text.replace(before, '    static ErrorOr<Process> adopt_native_child(u64 token);\n' + before))
    file_backend = generated/'LibCore/FilePosix.cpp'
    text = file_backend.read_text()
    before = '#if defined(O_PATH)'
    assert text.count(before) == 1
    file_backend.write_text(text.replace(before, '#if defined(__dross__)\n    static constexpr int directory_options = O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC;\n#elif defined(O_PATH)'))
    load('ladybird_native_network', HERE.parent/'network/prepare.py').install(generated/'LibCore')
    environment = generated/'LibCore/Environment.cpp'
    text = environment.read_text()
    text = text.replace('!defined(AK_OS_WINDOWS))', '!defined(AK_OS_WINDOWS) && !defined(__dross__))')
    text = text.replace('extern "C" char** environ;', 'extern "C" char** environ;\nextern "C" char** dross_environment_snapshot();')
    text = text.replace('    return environ;', '#if defined(AK_OS_DROSS)\n    return dross_environment_snapshot();\n#else\n    return environ;\n#endif')
    text = text.replace('#if defined(AK_OS_SERENITY)\n    auto rc = ::serenity_putenv', '''#if defined(AK_OS_DROSS)
    auto separator = env.find('=');
    if (!separator.has_value()) return unset(env);
    return set(env.substring_view(0, *separator), env.substring_view(*separator + 1), Overwrite::Yes);
#elif defined(AK_OS_SERENITY)
    auto rc = ::serenity_putenv''')
    # The native branch returns above; rc belongs to the POSIX branches only.
    text = text.replace('''    if (rc < 0)
        return Error::from_errno(errno);
    return {};
}

ErrorOr<void> clear()''', '''#if !defined(AK_OS_DROSS)
    if (rc < 0)
        return Error::from_errno(errno);
    return {};
#endif
}

ErrorOr<void> clear()''')
    environment.write_text(text)
    header=generated/'LibCore/MappedFile.h'
    text=header.read_text()
    before='    virtual ~MappedFile();'
    assert text.count(before)==1
    header.write_text(text.replace(before, '    // Explicit raw-capability entry points; regular fd APIs use Core file IDs.\n    static ErrorOr<NonnullOwnPtr<MappedFile>> map_from_native_handle_and_close(int, StringView, Mode = Mode::ReadOnly);\n    static ErrorOr<NonnullOwnPtr<MappedFile>> map_from_native_handle_range_and_close(int, StringView, off_t, size_t, Mode = Mode::ReadOnly);\n'+before))
    header=generated/'LibCore/DirIterator.h'
    text=header.read_text(); before='    DIR* m_dir = nullptr;'; assert text.count(before)==1
    header.write_text(text.replace(before,before+'\n    int m_native_fd = -1;'))
    if arch == 'riscv64':
        run(['patch','--batch','--fuzz=0','-p2','-d',generated,'-i',HERE.parent/'rv64/cage.patch'])
    shutil.copy2(HERE/'probe.cpp',generated/'LibGC/NativeProbe.cpp')
    generated = load('ladybird_dependencies', HERE.parent/'dependencies.py').publish_tree(generated, out/'source')
    staging.cleanup()
    files = re.search(r'set\(SOURCES(.*?)\n\)', (source/'Libraries/LibGC/CMakeLists.txt').read_text(), re.S).group(1).split()
    sources = [generated/'LibGC'/name for name in files]
    sources += [generated/'LibThreading'/name for name in ['Thread.cpp','ThreadPool.cpp']]
    sources += [generated/'LibCore'/name for name in ['ElapsedTimer.cpp','EventLoop.cpp','EventLoopImplementation.cpp','EventLoopDross.cpp','EventReceiver.cpp','ThreadEventQueue.cpp','Timer.cpp','Notifier.cpp','StatsLog.cpp','File.cpp','FilePosix.cpp','Directory.cpp','Environment.cpp','SystemDross.cpp','FileSystemDross.cpp','ProcessDross.cpp','Resource.cpp','ResourceImplementation.cpp','ResourceImplementationFile.cpp']]
    sources.append(generated/'LibGC/NativeProbe.cpp')
    sources.append(generated/'LibCore/AnonymousBufferDross.cpp')
    sources += [generated/'LibCore'/name for name in ['MappingDross.cpp','MappedFile.cpp','MappedFileDross.cpp','DirIteratorDross.cpp','EmbeddingDross.cpp','NativeChannelStream.cpp','ImmutableBytes.cpp']]
    sources += [generated/'LibCore'/name for name in ['SocketDross.cpp','SocketAddress.cpp','ProcessStatisticsDross.cpp']]
    flags = ['-std=c++23','-O2','-fno-exceptions','-frtti','-fno-pic','-ffunction-sections','-fdata-sections','-fno-omit-frame-pointer','-D_GNU_SOURCE','-DNDEBUG','-Wno-user-defined-literals','-Wno-unknown-warning-option','-I'+str(out/'ak/source'),'-I'+str(generated),'-I'+str(generated/'LibGC')]
    if arch=='x86_64': flags += ['-mno-red-zone']
    objects=out/'objects';objects.mkdir(parents=True,exist_ok=True)
    commands=[[SDK/'mesa/compiler.py','--cxx',f'--dross-arch={arch}',*flags,'-c',p,'-o',objects/(p.parent.name+'-'+p.stem+'.o')] for p in sources]
    with concurrent.futures.ThreadPoolExecutor(jobs) as executor:list(executor.map(run,commands))
    archive=out/'libladybird_gc_native.a';archive.unlink(missing_ok=True)
    run(['zig','ar','crs',archive,*[objects/(p.parent.name+'-'+p.stem+'.o') for p in sources]])
    (out/'build.json').write_text(json.dumps({'arch':arch,'commands':[[str(x) for x in c] for c in commands],'ak_archive':str(ak_archive),'gc_archive':str(archive),'header':str(generated/'LibGC/RustFFI.h'),'header_sha256':hashlib.sha256(gc_header.read_bytes()).hexdigest(),'prepared_source_sha256':{str(p.relative_to(generated)):hashlib.sha256(p.read_bytes()).hexdigest() for p in sorted(generated.rglob('*')) if p.is_file()}},indent=2)+'\n')
    return archive
if __name__=='__main__':
    p=argparse.ArgumentParser(description=__doc__);p.add_argument('--source',type=Path,required=True);p.add_argument('--out',type=Path,required=True);p.add_argument('--gc-header',type=Path,required=True);p.add_argument('--arch',default='x86_64',choices=['x86_64','aarch64','riscv64']);p.add_argument('-j',type=int,default=4);a=p.parse_args();build(a.source.resolve(),a.out.resolve(),a.gc_header.resolve(),a.arch,a.j)
