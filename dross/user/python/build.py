#!/usr/bin/env python3
"""Builds oscar-python, native MicroPython: a pinned source release, its C with this port as a library, then the
program. The source and everything built stay under target/."""
import sys, hashlib, json, os, subprocess, tarfile, urllib.request
from pathlib import Path

here = Path(__file__).resolve().parent
dross = here.parent.parent
VERSION = '1.29.0'
SHA256 = 'd925a7c664e79a2bdf3dfcb285ba5e2237041cc35a0bd4ee573b6c5711efeca0'
out = dross / 'target/micropython'
tools = dross / 'desktop/tools'


def main():
    out.mkdir(parents=True, exist_ok=True)
    archive = out / f'micropython-{VERSION}.tar.xz'
    if not archive.exists():
        partial = archive.with_suffix('.part')
        urllib.request.urlretrieve(f'https://micropython.org/resources/source/{archive.name}', partial)
        partial.replace(archive)
    if hashlib.sha256(archive.read_bytes()).hexdigest() != SHA256:
        raise SystemExit(f'checksum mismatch: {archive}')
    source = out / f'micropython-{VERSION}'
    if not source.exists():
        with tarfile.open(archive) as tar:
            tar.extractall(out, filter='data')
    build = out / 'build'
    zig = Path(json.loads(subprocess.check_output(['zig', 'env']))['lib_dir'])
    # Native x86-64 unless the first argument says riscv64.
    riscv = sys.argv[1:] == ['riscv64']
    target = 'riscv64gc-unknown-none-elf' if riscv else 'x86_64-unknown-none'
    cc = 'cc-native-rv64' if riscv else 'cc-native'
    libc = ['libc/include/riscv64-linux-musl', 'libc/include/generic-musl', 'libc/include/any-linux-any', 'libc/include/riscv-linux-any'] if riscv \
        else ['libc/include/x86_64-linux-musl', 'libc/include/generic-musl', 'libc/include/any-linux-any', 'libc/include/x86-linux-any']
    headers = ' '.join(f'-isystem {zig}/{d}' for d in libc)
    subprocess.run(['make', f'-j{min(os.cpu_count() or 2, 8)}', '-C', str(here / 'port'), f'TOP={source}', f'BUILD={build}',
                    f'CC={tools}/{cc}', f'CPP={tools}/{cc} -E', f'AR={tools}/ar-native', f'COPT={headers}', 'lib'], check=True, stdout=subprocess.DEVNULL,
                   # MicroPython's version comes from its release, not from the repository this is inside.
                   env={**os.environ, 'GIT_CEILING_DIRECTORIES': str(out)})
    environment = {**os.environ, 'OSCAR_MICROPYTHON_LIB': str(build)}
    subprocess.run(['cargo', 'build', '--manifest-path', str(here / 'Cargo.toml'), '--release', '--target', target,
                    '--target-dir', str(out / 'cargo')], cwd=dross, env=environment, check=True)
    print(out / f'cargo/{target}/release/oscar-python')


if __name__ == '__main__':
    main()
