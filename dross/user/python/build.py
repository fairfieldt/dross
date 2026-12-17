#!/usr/bin/env python3
"""Builds oscar-python, native MicroPython: a pinned source release, its C with this port as a library, then the
program. The source and everything built stay under target/."""
import argparse, hashlib, json, os, subprocess, sys, tarfile, urllib.request
from pathlib import Path

here = Path(__file__).resolve().parent
dross = here.parent.parent
sys.path.insert(0, str(dross / 'desktop/tools'))
import app_catalog  # noqa: E402 (the native targets and the flags each takes)

VERSION = '1.29.0'
SHA256 = 'd925a7c664e79a2bdf3dfcb285ba5e2237041cc35a0bd4ee573b6c5711efeca0'
out = dross / 'target/micropython'
tools = dross / 'desktop/tools'


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('arch', nargs='?', default='x86_64', choices=['x86_64', 'riscv64', 'riscv32', 'aarch64', 'i586'])
    args = parser.parse_args()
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
    build = out / f'build-{args.arch}'
    zig = Path(json.loads(subprocess.check_output(['zig', 'env']))['lib_dir'])
    # The C compiler, and the architecture's names in Zig's musl and Linux headers.
    cc, musl_arch, linux_arch = {
        'x86_64': ('cc-native', 'x86_64', 'x86'),
        'riscv64': ('cc-native-rv64', 'riscv64', 'riscv'),
        'riscv32': ('cc-native-rv32', 'riscv32', 'riscv'),
        'aarch64': ('cc-native-aarch64', 'aarch64', 'aarch64'),
        'i586': ('cc-native-i586', 'x86', 'x86'),
    }[args.arch]
    libc = [f'libc/include/{musl_arch}-linux-musl', 'libc/include/generic-musl',
            'libc/include/any-linux-any', f'libc/include/{linux_arch}-linux-any']
    copt = ' '.join(f'-isystem {zig}/{d}' for d in libc)
    if args.arch == 'i586':
        # The x87 keeps 64-bit significands in its registers, and clang says so (FLT_EVAL_METHOD 2), but MicroPython's
        # libm is written for every operation rounded to its type (its libm.h refuses any other). main.c sets the x87 to
        # round each result to a double's 53 bits, which makes it so; this has clang take it as so. Clang can't know
        # what the program sets, and would warn that it doesn't make it so itself, at every line (-Wpragmas).
        copt += ' -ffp-eval-method=source -Wno-pragmas'
    jobs = min(max(1, int(os.environ.get('CARGO_BUILD_JOBS', '4'))), 4)
    subprocess.run(['make', f'-j{jobs}', '-C', str(here / 'port'), f'TOP={source}', f'BUILD={build}',
                    f'CC={tools}/{cc}', f'CPP={tools}/{cc} -E', f'AR={tools}/ar-native', f'COPT={copt}', 'lib'], check=True, stdout=subprocess.DEVNULL,
                   # MicroPython's version comes from its release, not from the repository this is inside.
                   env={**os.environ, 'GIT_CEILING_DIRECTORIES': str(out)})
    environment = {**os.environ, **app_catalog.native_environment(args.arch), 'OSCAR_MICROPYTHON_LIB': str(build)}
    subprocess.run(['cargo', 'build', '--manifest-path', str(here / 'Cargo.toml'), '--release', *app_catalog.native_target(args.arch),
                    '--target-dir', str(out / 'cargo')], cwd=dross, env=environment, check=True)
    print(out / f'cargo/{app_catalog.NATIVE_TARGET[args.arch]}/release/oscar-python')


if __name__ == '__main__':
    main()
