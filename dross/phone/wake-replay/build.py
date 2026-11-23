#!/usr/bin/env python3
"""Build the standalone file-only recognizer; no phone access or system installation."""
import argparse
import hashlib
import os
from pathlib import Path
import shutil
import subprocess
import tarfile
import urllib.request

HERE = Path(__file__).resolve().parent
REV = '511126b492dcb267cf30d49d631946d7b61a9530'  # PocketSphinx 5.1.1
SHA = '9e20444c67c3381a0cef68a125c9c6b2830fdac278c5344dd6eab17228c988aa'
ROOT = HERE.parents[2] / 'target' / 'wake-replay'
TRIPLE = 'aarch64-unknown-linux-musl'


def run(*args, **kwargs):
    subprocess.run(args, check=True, **kwargs)


def build(phone):
    ROOT.mkdir(parents=True, exist_ok=True)
    archive = ROOT / 'source.tar.gz'
    if not archive.exists():
        temp = archive.with_suffix('.part')
        urllib.request.urlretrieve(f'https://codeload.github.com/cmusphinx/pocketsphinx/tar.gz/{REV}', temp)
        temp.replace(archive)
    with archive.open('rb') as f:
        if hashlib.file_digest(f, 'sha256').hexdigest() != SHA:
            raise SystemExit(f'bad source digest: {archive}')
    with tarfile.open(archive) as t:
        t.extractall(ROOT, filter='data')
    src = ROOT / ('pocketsphinx-' + REV)
    work = ROOT / ('phone' if phone else 'host')
    bundle = work / 'bundle'
    bundle.mkdir(parents=True, exist_ok=True)
    options = []
    cc, ar = 'cc', 'ar'
    if phone:
        def wrapper(name, command):
            path = work / name
            path.write_text(f'#!/bin/sh\nexec zig {command} "$@"\n')
            path.chmod(0o755)
            return str(path)
        cc, ar = wrapper('cc', 'cc -target aarch64-linux-musl'), wrapper('ar', 'ar')
        options = ['-DCMAKE_SYSTEM_NAME=Linux', '-DCMAKE_SYSTEM_PROCESSOR=aarch64',
                   f'-DCMAKE_C_COMPILER={cc}', f'-DCMAKE_AR={ar}', '-DCMAKE_EXE_LINKER_FLAGS=-static',
                   '-DCMAKE_RANLIB=' + wrapper('ranlib', 'ranlib')]
    lib = work / 'lib'
    run('cmake', '-S', src, '-B', lib, '-G', 'Ninja', '-DBUILD_TESTING=OFF',
        '-DCMAKE_BUILD_TYPE=Release', *options)
    run('cmake', '--build', lib, '--target', 'libpocketsphinx.a', '-j', '6')
    run(cc, '-O2', '-I', src / 'include', '-I', lib / 'include', '-c', HERE / 'detect.c', '-o', lib / 'detect.o')
    run(ar, 'rcs', lib / 'libwake_detector.a', lib / 'detect.o')
    cargo = work / 'cargo'
    env = dict(os.environ, WAKE_REPLAY_LIB=str(lib), CARGO_TARGET_DIR=str(cargo))
    if phone:
        env['CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER'] = 'rust-lld'
    run('cargo', 'build', '--locked', '--release', *(['--target', TRIPLE] if phone else []), cwd=HERE, env=env)
    shutil.copy2((cargo / TRIPLE if phone else cargo) / 'release/wake-replay', bundle / 'wake-replay')
    if phone:
        shutil.copy2(cargo / TRIPLE / 'release/oscar-wake-peer', bundle / 'oscar-wake-peer')
    shutil.copytree(src / 'model/en-us/en-us', bundle / 'en-us', dirs_exist_ok=True)
    shutil.copy2(src / 'LICENSE', bundle / 'LICENSE.pocketsphinx')
    (bundle / 'oscar.dict').write_text('hey HH EY\noscar AO S K ER\nopen OW P AH N\nbrowser B R AW Z ER\npause SIL\n')
    (bundle / 'browser.kws').write_text('hey oscar open browser\nhey oscar pause open browser\n')
    print(bundle)


if __name__ == '__main__':
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('target', choices=['host', 'phone'])
    build(p.parse_args().target == 'phone')
