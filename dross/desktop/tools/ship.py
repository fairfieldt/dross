#!/usr/bin/env python3
"""Ships a new version of a program to a running dross machine over SSH, with no new image. See README.md."""
import argparse, hashlib, os, re, subprocess, sys, tempfile
from pathlib import Path

desktop = Path(__file__).resolve().parents[1]
dross = desktop.parent
native = desktop / 'target/x86_64-unknown-none/release'
musl = desktop / 'target/x86_64-unknown-linux-musl/release'
NONE = ('--target', 'x86_64-unknown-none')
MUSL_ENV = {'CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER': 'rust-lld',
            'CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_RUSTFLAGS': '-C link-self-contained=yes'}
# Program: what builds it, where it lands, and what it needs in the environment.
PROGRAMS = {
    'oscar-scrawl': (('-p', 'oscar-scrawl', '--features', 'app', '--bins', *NONE), native, {}),
    'oscar-notepad': (('-p', 'oscar-notepad', '--features', 'app', '--bins', *NONE), native, {}),
    'oscar-webb3': (('-p', 'oscar-webb3', '--no-default-features', '--features', 'app', '--bin', 'oscar-webb3', *NONE), native, {}),
    'oscar-chat-gui': (('-p', 'oscar-chat', '--no-default-features', '--features', 'gui', '--bins', *NONE), native, {}),
    'oscar-term': (('-p', 'oscar-term', '--features', 'oscar-term/app', '--target', 'x86_64-unknown-linux-musl'), musl, MUSL_ENV),
}


def remote(host, command, **kwargs):
    known = Path.home() / '.ssh/known_hosts.oscar'
    ssh = ['ssh', '-o', 'BatchMode=yes', '-o', 'ConnectTimeout=5', '-o', 'StrictHostKeyChecking=accept-new',
           '-o', f'UserKnownHostsFile={known}', f'root@{host}', command]
    return subprocess.run(ssh, check=True, **kwargs)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('program', choices=sorted(PROGRAMS))
    parser.add_argument('--host', default=os.environ.get('OSCAR_HOST'))
    what = parser.add_mutually_exclusive_group()
    what.add_argument('--rollback', action='store_true', help='back to the version before')
    what.add_argument('--remove', action='store_true', help="back to the one built into the image")
    args = parser.parse_args()
    if not args.host:
        parser.error('set OSCAR_HOST or use --host')
    version = re.search(r'pub const VERSION: u16 = (\d+);', (desktop / 'core/src/protocol.rs').read_text())[1]
    folder = f'/oscar/bin/{version}'
    # The same address may be the machine's Linux.
    running = remote(args.host, 'uname -r', capture_output=True, text=True).stdout
    if 'dross' not in running:
        sys.exit(f'{args.host} is running {running.strip()}, not dross')
    path, new, previous = f'{folder}/{args.program}', f'{folder}/.{args.program}.new', f'{folder}/{args.program}.prev'
    if args.rollback:
        remote(args.host, f'test -e {previous} && mv {previous} {path} && sync')
        print(f'{args.program} rolled back. Close it and open it again to use it.')
        return
    if args.remove:
        remote(args.host, f'rm -f {path} {previous} && sync')
        print(f'{args.program} removed. Close it and open it again to use the built-in one.')
        return
    build, directory, environment = PROGRAMS[args.program]
    subprocess.run(['cargo', 'build', '--manifest-path', str(desktop / 'Cargo.toml'), '--release', *build], cwd=dross,
                   env={**os.environ, **environment}, check=True)
    # Stripped as the image's are: the launcher reads all of it at each start.
    sysroot = Path(subprocess.check_output(['rustc', '--print', 'sysroot'], text=True).strip())
    objcopy = next(sysroot.glob('lib/rustlib/*/bin/llvm-objcopy'))
    with tempfile.NamedTemporaryFile() as stripped:
        subprocess.run([objcopy, '--strip-all', directory / args.program, stripped.name], check=True)
        bytes = Path(stripped.name).read_bytes()
    digest = hashlib.sha256(bytes).hexdigest()
    remote(args.host, f'mkdir -p {folder} && cat > {new}', input=bytes)
    arrived = remote(args.host, f'sha256sum {new}', capture_output=True, text=True).stdout.split()[0]
    if arrived != digest:
        remote(args.host, f'rm -f {new}')
        sys.exit(f'the copy on {args.host} differs: {arrived}, not {digest}')
    # The rename replaces it whole, once what it names is on the disk.
    remote(args.host, f'sync && {{ ! test -e {path} || ln -f {path} {previous}; }} && mv {new} {path} && sync')
    print(f'{args.program} shipped, {len(bytes)} bytes. Close it and open it again to use it.')


if __name__ == '__main__':
    main()
