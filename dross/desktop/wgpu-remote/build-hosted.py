#!/usr/bin/env python3
"""Cross-build the existing Linux-hosted graphics backend; the game stays native."""
import argparse
import os
from pathlib import Path
import subprocess
HERE = Path(__file__).resolve().parent
p = argparse.ArgumentParser()
p.add_argument('--arch', choices=['x86_64', 'aarch64', 'riscv64'], default='x86_64')
p.add_argument('--libc', type=Path, required=True, help='Matching Mesa root lib/ld-musl-ARCH.so.1')
a = p.parse_args()
triples = {'x86_64': ('x86_64-unknown-linux-musl', 'x86_64-linux-musl'), 'aarch64': ('aarch64-unknown-linux-musl', 'aarch64-linux-musl'), 'riscv64': ('riscv64gc-unknown-linux-musl', 'riscv64-linux-musl')}
target, zig = triples[a.arch]
sysroot = Path(subprocess.check_output(['rustc', '--print', 'sysroot'], text=True).strip())
unwind = sysroot / f'lib/rustlib/{target}/lib/self-contained/libunwind.a'
if not a.libc.is_file() or not unwind.is_file():
    raise SystemExit('Install the matching Rust musl target and provide the matching musl loader')
tools = HERE / 'target/tools'
tools.mkdir(parents=True, exist_ok=True)
linker = tools / f'link-{a.arch}'
linker.write_text('''#!/bin/sh
for arg in "$@"; do
 shift
 case "$arg" in -lc|-ldl|-lgcc_s) ;; *) set -- "$@" "$arg" ;; esac
done
exec zig cc -target "$DROSS_GRAPHICS_ZIG" -dynamic "$@" "$DROSS_GRAPHICS_UNWIND" "$DROSS_GRAPHICS_LIBC" -Wl,--dynamic-linker="$DROSS_GRAPHICS_LOADER"
''')
linker.chmod(0o755)
env = dict(os.environ, DROSS_GRAPHICS_ZIG=zig, DROSS_GRAPHICS_UNWIND=str(unwind), DROSS_GRAPHICS_LIBC=str(a.libc.resolve()), DROSS_GRAPHICS_LOADER=f'/lib/ld-musl-{a.arch}.so.1')
env[f'CARGO_TARGET_{target.upper().replace("-", "_")}_LINKER'] = str(linker)
env[f'CARGO_TARGET_{target.upper().replace("-", "_")}_RUSTFLAGS'] = '-C target-feature=-crt-static -C link-self-contained=no'
subprocess.run(['cargo', 'build', '--locked', '--release', '--manifest-path', str(HERE / 'Cargo.toml'), '-p', 'oscar-wgpu-service', '--bin', 'oscar-wgpu-service', '--target', target, '--target-dir', str(HERE / 'target')], cwd=HERE, env=env, check=True)
print(HERE / f'target/{target}/release/oscar-wgpu-service')
