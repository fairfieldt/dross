#!/usr/bin/env python3
"""Build pinned ICU and LLVM-libc math for the native Ladybird engine."""
import argparse
import concurrent.futures
import hashlib
import json
from pathlib import Path
import subprocess
import sys

HERE = Path(__file__).resolve().parent
LADYBIRD = HERE.parent
SDK = LADYBIRD.parents[1] / 'toolchain'
sys.path.insert(0, str(LADYBIRD))
from dependencies import fetch, unpack, native_toolchain_identity, native_toolchain_hash
from prepare import prepare

ICU_SHA = '04a49455e1489030c520a4bfd2664fa2171e7938d08f2acdbbcb1fda976639fd8b1f0704f2eec89ba59a7b6d118ceaab6ec5a096e40d9085a0895d91ce225245'
LLVM_REV = 'e54169423e7ee5d8b41c2f1b6f7a59000c901ee0'
LLVM_SHA = '4ab7f1f2c49a661148b38414c16d3600467f43a295ab0383358098eb2434dd0c21ea202da25bcd466d3b8f1b397527dd7793f4a7025f79388492fee291947bed'


def run(command):
    print(' '.join(map(str, command)), flush=True)
    subprocess.run(list(map(str, command)), check=True)


def build(arch, out, jobs=4):
    out = Path(out).resolve()
    out.mkdir(parents=True, exist_ok=True)
    cache = LADYBIRD / 'target/dependencies'
    icu_archive = fetch('https://github.com/unicode-org/icu/releases/download/release-78.3/icu4c-78.3-sources.tgz', cache/'icu.tar.gz', ICU_SHA)
    icu = unpack(icu_archive, out/'icu', 'icu/', [HERE/'native.patch'])
    llvm_archive = fetch(f'https://codeload.github.com/llvm/llvm-project/tar.gz/{LLVM_REV}', cache/'llvm-libc.tar.gz', LLVM_SHA)
    llvm = unpack(llvm_archive, out/'llvm-libc', f'llvm-project-{LLVM_REV}/libc/')
    upstream = prepare()
    common = icu/'source/common'
    i18n = icu/'source/i18n'
    includes = [common, i18n]
    definitions = ['U_STATIC_IMPLEMENTATION', 'U_PLATFORM=U_PF_DROSS', 'U_PLATFORM_IMPLEMENTS_POSIX=0',
                   'U_HAVE_NL_LANGINFO_CODESET=0', 'U_HAVE_DIRENT_H=0', 'U_POSIX_LOCALE=0',
                   'U_CHARSET_IS_UTF8=1', 'UCONFIG_NO_FILE_IO=1', 'U_ENABLE_DYLOAD=0']
    flags = ['-std=c++23', '-O2', '-fno-exceptions', '-frtti', '-fno-pic', '-ffunction-sections', '-fdata-sections']
    if arch == 'x86_64':
        flags += ['-mno-red-zone']
    commands = []
    archives = {}
    compiler = [SDK/'mesa/compiler.py', '--cxx', f'--dross-arch={arch}']
    for name, directory, definition in [('icuuc', common, 'U_COMMON_IMPLEMENTATION'), ('icui18n', i18n, 'U_I18N_IMPLEMENTATION')]:
        objects = out/name
        objects.mkdir(exist_ok=True)
        sources = [directory/line.strip() for line in (directory/'sources.txt').read_text().splitlines() if line.strip() and not line.startswith('#')]
        archives[name] = [objects/(source.stem+'.o') for source in sources]
        commands += [[*compiler, *flags, *['-I'+str(p) for p in includes], *['-D'+d for d in definitions], '-D'+definition,
                      '-c', source, '-o', obj] for source, obj in zip(sources, archives[name])]
    math_object = out/'math.o'
    commands.append([*compiler, *flags, '-I'+str(upstream), '-I'+str(llvm), '-c', upstream/'AK/MathFunctions.cpp', '-o', math_object])
    archives['ladybird_math'] = [math_object]
    # ICU's authenticated release includes the complete, little-endian data.
    # All supported Dross architectures are little-endian; no host generator is used.
    data = out/'icudata.S'
    assembly = '.section .rodata\n.balign 16\n.global icudt78_dat\nicudt78_dat:\n.incbin "'+str(icu/'source/data/in/icudt78l.dat')+'"\n'
    if not data.exists() or data.read_text() != assembly:
        data.write_text(assembly)
    archives['icudata'] = [out/'icudata.o']
    commands.append([SDK/'mesa/compiler.py', f'--dross-arch={arch}', '-c', data, '-o', out/'icudata.o'])
    signature = hashlib.sha256((Path(__file__).read_text()+(HERE/'native.patch').read_text()+(LADYBIRD/'upstream.json').read_text()).encode()).hexdigest()
    compiler_identity = native_toolchain_hash()
    def compile_one(command):
        obj = Path(command[-1])
        source = Path(command[command.index('-c')+1])
        stamp = obj.with_suffix('.json')
        key = {'signature':signature, 'toolchain':compiler_identity, 'command':list(map(str,command)), 'source':hashlib.sha256(source.read_bytes()).hexdigest()}
        if obj.exists() and stamp.exists() and json.loads(stamp.read_text()) == key:
            return
        run(command)
        stamp.write_text(json.dumps(key))
    with concurrent.futures.ThreadPoolExecutor(jobs) as pool:
        list(pool.map(compile_one, commands))
    for name, objects in archives.items():
        archive = out/('lib'+name+'.a')
        archive.unlink(missing_ok=True)
        run(['zig', 'ar', 'crs', archive, *objects])
    manifest = {'arch':arch, 'includes':list(map(str, includes)), 'definitions':definitions,
                'toolchain':native_toolchain_identity(),
                'archives':{name:str(out/('lib'+name+'.a')) for name in archives},
                'icu_sha512':ICU_SHA, 'llvm_revision':LLVM_REV, 'llvm_sha512':LLVM_SHA,
                'commands':[[str(x) for x in command] for command in commands]}
    (out/'build.json').write_text(json.dumps(manifest, indent=2)+'\n')
    return manifest


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--arch', choices=['x86_64','aarch64','riscv64'], default='x86_64')
    parser.add_argument('--out', type=Path, required=True)
    parser.add_argument('-j', '--jobs', type=int, default=4)
    args = parser.parse_args()
    build(args.arch, args.out, args.jobs)
