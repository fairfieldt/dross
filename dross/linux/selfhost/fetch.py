#!/usr/bin/env python3
"""Fetches what a guest needs to build dross, all pinned by packages.lock, for linux/mkroot.py: target/selfhost/rust.tar (Rust for
musl, in /usr/local), nightly.tar (netstack3's pinned nightly, in /opt/nightly), zig.tar (in /opt/zig), alpine-cc.tar (Alpine's C
compiler, make, Python, git and the rest) and cli/ (crates.io programs with what they depend on). This script runs nothing it
fetches: cargo only copies the crates' sources, and runs from elsewhere so that it reads none of their configuration.

  usage: linux/selfhost/fetch.py [--relock]      --relock resolves the packages again and rewrites the lock"""
import argparse, hashlib, json, re, shutil, subprocess, tarfile, urllib.request
from pathlib import Path

here = Path(__file__).resolve().parent
out = here.parent.parent / 'target/selfhost'
lock_file = here / 'packages.lock'
RUST = '1.99.1'
# Component, the target it was built for, and its directory in the tarball.
RUST_COMPONENTS = [('rustc', 'x86_64-unknown-linux-musl', 'rustc'), ('cargo', 'x86_64-unknown-linux-musl', 'cargo'),
                   ('llvm-tools', 'x86_64-unknown-linux-musl', 'llvm-tools-preview'),
                   ('rust-std', 'x86_64-unknown-linux-musl', 'rust-std-x86_64-unknown-linux-musl'),
                   ('rust-std', 'x86_64-unknown-none', 'rust-std-x86_64-unknown-none'),
                   ('rust-std', 'x86_64-unknown-uefi', 'rust-std-x86_64-unknown-uefi')]
# netstack3/rust-toolchain.toml.
NIGHTLY_DATE = '2026-11-01'
NIGHTLY_COMPONENTS = [('rustc', 'x86_64-unknown-linux-musl', 'rustc'), ('cargo', 'x86_64-unknown-linux-musl', 'cargo'),
                      ('rust-std', 'x86_64-unknown-linux-musl', 'rust-std-x86_64-unknown-linux-musl'),
                      ('rust-std', 'x86_64-unknown-none', 'rust-std-x86_64-unknown-none')]
ZIG = 'zig-x86_64-linux-0.14.1'
RUST_SKIP = ('share/doc', 'share/man', 'share/zsh', 'etc/', 'libexec/cargo-credential')
MIRROR = 'https://dl-cdn.alpinelinux.org/alpine/v3.24/main/x86_64'
WANTED = ['gcc', 'binutils', 'musl-dev', 'linux-headers', 'make', 'patch', 'python3', 'e2fsprogs', 'e2fsprogs-extra', 'openssh-keygen', 'bzip2', 'git']
# Built in the guest by tests/cli.sh, under /cli. Each crate's own Cargo.lock pins what it depends on.
CRATES = [('ripgrep', '15.2.0'), ('fd-find', '10.5.1'), ('hyperfine', '2.0.0')]
# Provided by what the root already has.
ALREADY = {'musl'}


def fetch(url, file, lock, new_lock):
    if not file.exists():
        with urllib.request.urlopen(url, timeout=600) as response:
            data = response.read()
        partial = file.with_suffix('.part')
        partial.write_bytes(data)
        partial.replace(file)
    sha256 = hashlib.sha256(file.read_bytes()).hexdigest()
    if lock and lock.get(file.name) != sha256:
        raise SystemExit(f'checksum mismatch or not locked: {file}')
    new_lock[file.name] = sha256
    return file


def resolve():
    """The packages WANTED needs, from Alpine's index."""
    index_file = out / 'APKINDEX.tar.gz'
    with urllib.request.urlopen(f'{MIRROR}/APKINDEX.tar.gz', timeout=120) as response:
        index_file.write_bytes(response.read())
    with tarfile.open(index_file) as tar:
        index = tar.extractfile('APKINDEX').read().decode()
    packages, provides = {}, {}
    for block in index.split('\n\n'):
        fields = dict(line.split(':', 1) for line in block.splitlines() if ':' in line[:2])
        if 'P' not in fields:
            continue
        packages[fields['P']] = fields
        for item in fields.get('p', '').split():
            provides.setdefault(re.split(r'[=<>~]', item)[0], fields['P'])
    chosen, queue = set(), list(WANTED)
    while queue:
        name = re.split(r'[=<>~]', queue.pop())[0]
        if name.startswith('!'):
            continue
        name = name if name in packages else provides[name]
        if name in chosen or name in ALREADY:
            continue
        chosen.add(name)
        queue += packages[name].get('D', '').split()
    return [f"{name}-{packages[name]['V']}.apk" for name in sorted(chosen)]


def pack_tree(tar, prefix, packed, into, skip=()):
    """Copies the files under prefix in tar to into in packed."""
    for member in tar:
        relative = member.name[len(prefix):]
        if not member.name.startswith(prefix) or '..' in member.name.split('/') or member.isdir() or relative.startswith(skip):
            continue
        data = tar.extractfile(member) if member.isfile() else None
        member.name = into + relative
        packed.addfile(member, data)


def pack_rust(tar_name, url, version, components, into, lock, new_lock):
    with tarfile.open(out / tar_name, 'w', format=tarfile.PAX_FORMAT) as packed:
        for name, target, inner in components:
            base = f'{name}-{version}-{target}'
            file = fetch(f'{url}/{base}.tar.xz', out / f'{base}.tar.xz', lock, new_lock)
            with tarfile.open(file, 'r:xz') as tar:
                pack_tree(tar, f'{base}/{inner}/', packed, into, RUST_SKIP)


def pack_zig(lock, new_lock):
    file = fetch(f'https://ziglang.org/download/0.14.1/{ZIG}.tar.xz', out / f'{ZIG}.tar.xz', lock, new_lock)
    with tarfile.open(out / 'zig.tar', 'w', format=tarfile.PAX_FORMAT) as packed, tarfile.open(file, 'r:xz') as tar:
        pack_tree(tar, f'{ZIG}/', packed, 'opt/zig/', ('doc/',))


def pack_alpine(apks, lock, new_lock):
    with tarfile.open(out / 'alpine-cc.tar', 'w', format=tarfile.PAX_FORMAT) as packed:
        for apk_name in apks:
            file = fetch(f'{MIRROR}/{apk_name}', out / apk_name, lock, new_lock)
            # An apk is three gzip streams of tar: signature, control and the files. Only the last has real paths.
            with tarfile.open(file, 'r:gz', ignore_zeros=True) as apk:
                for member in apk:
                    if member.name.startswith('.') or member.name.startswith('/') or '..' in member.name.split('/'):
                        continue
                    data = apk.extractfile(member) if member.isfile() else None
                    # Alpine records a checksum per file in PAX headers, which mean nothing in the root.
                    member.pax_headers = {}
                    packed.addfile(member, data)


def pack_crates(lock, new_lock):
    tree = out / 'cli/cli'
    tree.mkdir(parents=True, exist_ok=True)
    crates = out / 'crates'
    crates.mkdir(exist_ok=True)
    for name, version in CRATES:
        base = f'{name}-{version}'
        file = fetch(f'https://static.crates.io/crates/{name}/{base}.crate', crates / f'{base}.crate', lock, new_lock)
        to = tree / base
        if (to / 'vendor').exists():
            continue
        shutil.rmtree(to, ignore_errors=True)
        with tarfile.open(file, 'r:gz') as tar:
            tar.extractall(tree, filter='data')
        # target/ is under this repository's workspace, and cargo would take the crate for a member of it.
        with open(to / 'Cargo.toml', 'a') as file:
            file.write('\n[workspace]\n')
        config = subprocess.run(['cargo', 'vendor', '--locked', '--versioned-dirs', '--manifest-path', to / 'Cargo.toml', to / 'vendor'],
                                cwd=out, capture_output=True, text=True, check=True).stdout
        (to / '.cargo').mkdir(exist_ok=True)
        with open(to / '.cargo/config.toml', 'a') as file:
            file.write('\n' + config.replace(str(to / 'vendor'), 'vendor'))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--relock', action='store_true')
    args = parser.parse_args()
    out.mkdir(parents=True, exist_ok=True)
    lock = {} if args.relock or not lock_file.exists() else json.loads(lock_file.read_text())
    apks = [name for name in lock if name.endswith('.apk')] or resolve()
    new_lock = {}
    pack_rust('rust.tar', 'https://static.rust-lang.org/dist', RUST, RUST_COMPONENTS, 'usr/local/', lock, new_lock)
    pack_rust('nightly.tar', f'https://static.rust-lang.org/dist/{NIGHTLY_DATE}', 'nightly', NIGHTLY_COMPONENTS, 'opt/nightly/', lock, new_lock)
    pack_zig(lock, new_lock)
    pack_alpine(apks, lock, new_lock)
    pack_crates(lock, new_lock)
    if new_lock != lock:
        lock_file.write_text(json.dumps(new_lock, indent=1, sort_keys=True) + '\n')
    print(f'{out}: {len(new_lock)} packages')


if __name__ == '__main__':
    main()
