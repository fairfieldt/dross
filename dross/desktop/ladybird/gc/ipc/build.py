#!/usr/bin/env python3
"""Build upstream LibIPC with native channel ownership and notifications."""
import argparse
import concurrent.futures
import importlib.util
import json
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

sys.dont_write_bytecode = True

HERE = Path(__file__).resolve().parent
LADYBIRD = HERE.parent.parent
SDK = LADYBIRD.parents[1] / 'toolchain'

def replace(path, old, new):
    text = path.read_text()
    if text.count(old) != 1:
        raise ValueError(f'Expected exactly one native port site in {path}: {old!r}')
    path.write_text(text.replace(old, new))

def run(command):
    print(' '.join(map(str, command)), flush=True)
    subprocess.run(list(map(str, command)), check=True)

def build(source, out, gc_build, js_build, arch='x86_64', jobs=4):
    spec = importlib.util.spec_from_file_location('ladybird_prepare', LADYBIRD / 'prepare.py')
    prepare = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(prepare)
    source = prepare.prepare(source)
    out.mkdir(parents=True, exist_ok=True)
    staging = tempfile.TemporaryDirectory(prefix='prepare-', dir=out)
    generated = Path(staging.name)
    ipc = generated / 'LibIPC'
    (generated / 'LibCore').mkdir(parents=True, exist_ok=True)
    shutil.copy2(HERE.parent / 'native.h', generated / 'LibCore/native.h')
    shutil.copytree(source / 'Libraries/LibIPC', ipc, dirs_exist_ok=True)
    for name in ['TransportNative.h', 'TransportNative.cpp', 'FileNative.cpp', 'StartupTransportNative.cpp']:
        shutil.copy2(HERE / name, ipc / name)
    shutil.copy2(LADYBIRD / 'runtime-js/ipc-native.h', ipc / 'ipc-native.h')
    # Native capabilities are not Core::File IDs. Apply the ownership boundary at
    # the platform-specific source selection rather than emulate Unix descriptors.
    for name in ['Attachment.cpp', 'AutoCloseFileDescriptor.cpp']:
        path = ipc / name
        text = path.read_text().replace('#include <LibCore/System.h>', '#include <LibCore/native.h>')
        text = text.replace('Core::System::close(m_fd)', 'ladybird_dross_handle_close(static_cast<uint32_t>(m_fd))')
        path.write_text(text)
    replace(ipc / 'Forward.h', '#if defined(AK_OS_MACOS) || defined(AK_OS_IOS)',
            '#if defined(AK_OS_DROSS)\nclass TransportNative;\nusing Transport = TransportNative;\n#elif defined(AK_OS_MACOS) || defined(AK_OS_IOS)')
    replace(ipc / 'Transport.h', '#if defined(AK_OS_MACOS) || defined(AK_OS_IOS)',
            '#if defined(AK_OS_DROSS)\n#    include <LibIPC/TransportNative.h>\n#elif defined(AK_OS_MACOS) || defined(AK_OS_IOS)')
    replace(ipc / 'Transport.h', '#if !defined(AK_OS_MACOS) && !defined(AK_OS_IOS) && !defined(AK_OS_WINDOWS)',
            '#if !defined(AK_OS_DROSS) && !defined(AK_OS_MACOS) && !defined(AK_OS_IOS) && !defined(AK_OS_WINDOWS)')
    replace(ipc / 'Encoder.cpp', 'VERIFY(fd >= 0);', 'VERIFY(fd != -1);')
    replace(ipc / 'TransportHandle.cpp', '#include <LibCore/System.h>', '#include <LibCore/System.h>\n#include <LibCore/native.h>')
    replace(ipc / 'TransportHandle.cpp', '    int fds[2] {};\n    TRY(Core::System::socketpair(AF_LOCAL, SOCK_STREAM | SOCK_CLOEXEC, 0, fds));',
            '    uint32_t raw[2];\n    auto result = ladybird_dross_channel_pair(&raw[0], &raw[1]);\n    if (result < 0) return Error::from_errno(-result);\n    int fds[2] { static_cast<int>(raw[0]), static_cast<int>(raw[1]) };')
    spec = importlib.util.spec_from_file_location('ladybird_dependencies', LADYBIRD / 'dependencies.py')
    dependencies = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(dependencies)
    generated = dependencies.publish_tree(generated, out / 'source')
    staging.cleanup()
    ipc = generated / 'LibIPC'
    files = ['AutoCloseFileDescriptor.cpp', 'Connection.cpp', 'Decoder.cpp', 'Encoder.cpp', 'FileNative.cpp',
             'Message.cpp', 'RawAttachment.cpp', 'RawMessage.cpp', 'ReceivedMessageBytes.cpp',
             'StartupTransportNative.cpp', 'ThreadSafeMessagePoster.cpp', 'TransportHandle.cpp',
             'Attachment.cpp', 'TransportNative.cpp']
    flags = ['-std=c++23', '-O2', '-fno-exceptions', '-frtti', '-fno-pic', '-ffunction-sections',
             '-fdata-sections', '-D_GNU_SOURCE', '-DNDEBUG', '-Wno-user-defined-literals']
    if arch == 'x86_64': flags.append('-mno-red-zone')
    for p in [generated, gc_build / 'source', gc_build / 'ak/source', js_build / 'source', source / 'Libraries']:
        flags.append('-I' + str(p))
    objects = out / 'objects'
    objects.mkdir(parents=True, exist_ok=True)
    commands = [[SDK / 'mesa/compiler.py', '--cxx', f'--dross-arch={arch}', *flags, '-c', ipc / p,
                 '-o', objects / (p + '.o')] for p in files]
    commands.append([SDK / 'mesa/compiler.py', '--cxx', f'--dross-arch={arch}', *flags, '-c', HERE / 'probe.cpp', '-o', objects / 'probe.o'])
    with concurrent.futures.ThreadPoolExecutor(jobs) as executor:
        list(executor.map(run, commands))
    archive = out / 'libladybird_ipc_native.a'
    archive.unlink(missing_ok=True)
    run(['zig', 'ar', 'crs', archive, *[c[-1] for c in commands]])
    (out / 'build.json').write_text(json.dumps({'arch': arch, 'archive': str(archive),
        'includes': [str(generated)], 'commands': [[str(x) for x in c] for c in commands]}, indent=2) + '\n')

if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    for flag in ['source', 'out', 'gc-build', 'js-build']:
        parser.add_argument('--' + flag, type=Path, required=True)
    parser.add_argument('--arch', default='x86_64', choices=['x86_64', 'aarch64', 'riscv64'])
    parser.add_argument('-j', type=int, default=4)
    args = parser.parse_args()
    build(args.source.resolve(), args.out.resolve(), args.gc_build.resolve(), args.js_build.resolve(), args.arch, args.j)
