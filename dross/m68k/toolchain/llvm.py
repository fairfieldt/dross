#!/usr/bin/env python3
"""Build the matching Rust LLVM dylib with the m68k correctness patches."""
import os
import hashlib
from pathlib import Path
import platform
import subprocess as sp
import sys
import tomllib

DROSS = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(DROSS/'tools'))
import pinned

LLVM = 'bd7951a39a64ff0079af1bdbe48711edb39b059f'
CCR = 'e7dd336e0f7884c34108a1e722205a16c3f5307b'
CACHE = DROSS/'target/q800-llvm'


def main():
    if platform.system() != 'Darwin' or platform.machine() != 'arm64':
        raise SystemExit('the q800 patched compiler is currently qualified only on macOS arm64')
    pins = tomllib.loads((DROSS/'platforms.toml').read_text())['inputs']['q800-llvm']['files']
    patch = pinned.fetch(f'https://github.com/llvm/llvm-project/commit/{CCR}.patch',
                         pins['m68k-ccr.patch'],
                         CACHE/'upstream-ccr.patch')

    local_patch = Path(__file__).with_name('frame-index.patch')
    version = f'{CCR[:12]}-{hashlib.sha256(local_patch.read_bytes()).hexdigest()[:12]}'

    def prepare(source):
        for patchfile in (patch, local_patch):
            with patchfile.open('rb') as data:
                sp.run(['patch', '-p1'], cwd=source, stdin=data, check=True)

    source = pinned.source_tree(f'https://codeload.github.com/rust-lang/llvm-project/tar.gz/{LLVM}',
                                pins['rust-llvm.tar.gz'],
                                CACHE, f'llvm-project-{LLVM}', prepare, version)
    sdk = sp.check_output(['xcrun', '--show-sdk-path'], text=True).strip()
    c = sp.check_output(['xcrun', '--find', 'clang'], text=True).strip()
    cxx = sp.check_output(['xcrun', '--find', 'clang++'], text=True).strip()
    build = CACHE/f'build-{CCR[:12]}'
    # These are the target initializers that the pinned Rust driver links against.
    targets = 'AArch64;AMDGPU;ARM;AVR;BPF;Hexagon;LoongArch;Mips;MSP430;NVPTX;PowerPC;RISCV;Sparc;SystemZ;WebAssembly;X86'
    sp.run(['cmake', '-S', source/'llvm', '-B', build, '-G', 'Ninja',
            f'-DCMAKE_OSX_SYSROOT={sdk}', f'-DCMAKE_C_COMPILER={c}', f'-DCMAKE_CXX_COMPILER={cxx}',
            '-DCMAKE_BUILD_TYPE=Release', '-DCMAKE_C_FLAGS_RELEASE=-O1 -DNDEBUG',
            '-DCMAKE_CXX_FLAGS_RELEASE=-O1 -DNDEBUG',
            f'-DLLVM_TARGETS_TO_BUILD={targets}', '-DLLVM_EXPERIMENTAL_TARGETS_TO_BUILD=CSKY;M68k;Xtensa',
            '-DLLVM_BUILD_LLVM_DYLIB=ON', '-DLLVM_LINK_LLVM_DYLIB=ON',
            *[f'-DLLVM_{feature}=OFF' for feature in (
                'INCLUDE_TESTS', 'INCLUDE_EXAMPLES', 'INCLUDE_BENCHMARKS', 'ENABLE_ZSTD',
                'ENABLE_LIBXML2', 'ENABLE_BINDINGS', 'ENABLE_TERMINFO', 'ENABLE_Z3_SOLVER',
                'ENABLE_LIBEDIT', 'ENABLE_ASSERTIONS')]], check=True)
    jobs = os.environ.get('CARGO_BUILD_JOBS', str(min(os.cpu_count() or 1, 16)))
    sp.run(['cmake', '--build', build, '--target', 'LLVM', '-j', jobs], check=True)
    (build/'patch.version').write_text(version + '\n')


if __name__ == '__main__':
    main()
