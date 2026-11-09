#!/usr/bin/env python3
"""Build native game/session and the platform graphics service."""
import argparse
import json
import os
from pathlib import Path
import subprocess

HERE = Path(__file__).resolve().parent
DROSS = HERE.parents[1]
p = argparse.ArgumentParser()
p.add_argument('--arch', choices=['x86_64','aarch64','riscv64'], default='x86_64')
p.add_argument('--libc', type=Path, default=os.environ.get('DROSS_MUSL_LIBC'))
a = p.parse_args()
if a.libc is None or not a.libc.is_file():
    raise SystemExit('Set DROSS_MUSL_LIBC or --libc to the packaged musl loader')
target = {'x86_64':'x86_64-unknown-none','aarch64':'aarch64-unknown-none','riscv64':'riscv64gc-unknown-none-elf'}[a.arch]
hosted = {'x86_64':'x86_64-unknown-linux-musl','aarch64':'aarch64-unknown-linux-musl','riscv64':'riscv64gc-unknown-linux-musl'}[a.arch]
subprocess.run(['python3',DROSS/'toolchain/build.py','--arch',a.arch,HERE/'Cargo.toml','--bin','oscar-quake-wgpu'],check=True,cwd=DROSS)
artifacts = json.loads((DROSS/f'toolchain/target/artifacts-{a.arch}.json').read_text())
game = next(Path(name) for name in artifacts if Path(name).name == 'oscar-quake-wgpu')
subprocess.run(['cargo','build','--locked','--release','--manifest-path',DROSS/'desktop/Cargo.toml','--target',target,'-p','oscar-quake-session','--features','native'],check=True,cwd=DROSS)
if a.arch == 'x86_64':
    subprocess.run(['python3',DROSS/'desktop/wgpu-remote/build-native.py'],check=True,cwd=DROSS)
    service = DROSS/'toolchain/target/build/x86_64-unknown-dross/release/oscar-wgpu-service'
else:
    subprocess.run(['python3',DROSS/'desktop/wgpu-remote/build-hosted.py','--arch',a.arch,'--libc',a.libc.resolve()],check=True,cwd=DROSS)
    service = DROSS/f'desktop/wgpu-remote/target/{hosted}/release/oscar-wgpu-service'
sysroot = Path(subprocess.check_output(['rustc','--print','sysroot'],text=True).strip())
objcopy = next(sysroot.glob('lib/rustlib/*/bin/llvm-objcopy'))
out = HERE/f'target/native-{a.arch}/bin'
out.mkdir(parents=True,exist_ok=True)
for name,source in [('oscar-quake-wgpu',game),('oscar-quake-session',DROSS/f'desktop/target/{target}/release/oscar-quake-session'),('oscar-wgpu-service',service)]:
    subprocess.run([objcopy,'--strip-all',source,out/name],check=True)
    print(out/name)
