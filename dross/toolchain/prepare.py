#!/usr/bin/env python3
"""Prepare a private Rust library tree; never modify the installed toolchain."""
import json
import os
from pathlib import Path
import shutil
import subprocess

HERE = Path(__file__).resolve().parent
OUT = HERE / 'target'
VERSION = '1.99.1'
COMMIT = '58cf8f9c35b355199727627d07ae34a4e2846d67'


def prepare():
    version = subprocess.check_output(['rustc', '-Vv'], text=True)
    if f'commit-hash: {COMMIT}' not in version or f'release: {VERSION}\n' not in version:
        raise SystemExit(f'Use Rust {VERSION} ({COMMIT}); the std overlay is version-specific.')
    sysroot = Path(subprocess.check_output(['rustc', '--print', 'sysroot'], text=True).strip())
    source = sysroot / 'lib/rustlib/src/rust/library'
    if not (source / 'std/src/lib.rs').exists():
        raise SystemExit('Install rust-src for the selected toolchain.')
    library = OUT / 'rust/library'
    shutil.copytree(source, library, dirs_exist_ok=True)

    def replace(path, before, after):
        file = library / path
        text = file.read_text()
        if before not in text:
            raise SystemExit(f'Overlay no longer matches {file}: {before!r}')
        file.write_text(text.replace(before, after, 1))

    selections = {
        'net/connection': 'mod dross; pub use dross::*;',
        'pal': 'mod dross; pub use dross::*;',
        'alloc': 'mod dross; use dross as imp;',
        'fs': 'mod dross; use dross as imp;',
        'args': 'mod dross; pub use dross::*;',
        'env': 'mod dross; pub use dross::*;',
        'stdio': 'mod dross; pub use dross::*;',
        'pipe': 'mod dross; pub use dross::{Pipe, pipe}; pub(crate) use dross::error;',
        'process': 'mod dross; use dross as imp;',
        'paths': 'mod dross; use dross as imp; pub(crate) use dross::{startup, resolve};',
        'thread': 'mod dross; pub use dross::*;',
        'time': 'mod dross; use dross as imp;',
        'random': 'mod dross; pub use dross::fill_bytes;',
        'sync/futex': 'mod dross; pub use dross::*;',
    }
    for module, body in selections.items():
        replace(f'std/src/sys/{module}/mod.rs', 'cfg_select! {',
                f'cfg_select! {{\n    target_os = "dross" => {{ {body} }}')
    for module in ['args', 'env']:
        replace(f'std/src/sys/{module}/mod.rs', '#[cfg(any(', '#[cfg(any(\n    target_os = "dross",')
    for module in ['mutex', 'condvar', 'rwlock', 'once', 'thread_parking']:
        replace(f'std/src/sys/sync/{module}/mod.rs', '    any(',
                '    any(\n        target_os = "dross",')
    replace('std/src/sys/thread_local/mod.rs', 'pub(crate) mod key {\n    cfg_select! {',
            '''pub(crate) mod key {
    cfg_select! {
        target_os = "dross" => {
            mod racy;
            mod dross;
            pub(super) use racy::LazyKey;
            pub(super) use dross::{Key, get, set};
            use dross::{create, destroy};
        }''')
    replace('std/build.rs', 'if target_os == "linux"', 'if target_os == "dross" || target_os == "linux"')
    replace('std/src/sys/io/error/mod.rs', 'cfg_select! {',
            'cfg_select! {\n    target_os = "dross" => { mod dross; pub use dross::*; }')
    replace('std/src/sys/exit.rs', 'pub fn exit(code: i32) -> ! {\n    cfg_select! {',
            'pub fn exit(code: i32) -> ! {\n    cfg_select! {\n        target_os = "dross" => { unsafe { crate::sys::pal::dross_host_exit(code) } }')
    replace('std/src/sys/env_consts.rs', 'cfg_unordered! {', '\n'.join([
        'cfg_unordered! {', '#[cfg(target_os = "dross")]', 'pub mod os {',
        'pub const FAMILY: &str = ""; pub const OS: &str = "dross";',
        'pub const DLL_PREFIX: &str = "lib"; pub const DLL_SUFFIX: &str = ".so";',
        'pub const DLL_EXTENSION: &str = "so"; pub const EXE_SUFFIX: &str = "";',
        'pub const EXE_EXTENSION: &str = "";', '}']))
    shutil.copytree(HERE / 'std', library / 'std', dirs_exist_ok=True)
    env = dict(os.environ, RUSTC_BOOTSTRAP='1')
    for arch, base in [('x86_64', 'x86_64-unknown-none'), ('aarch64', 'aarch64-unknown-none'),
                       ('riscv64', 'riscv64gc-unknown-none-elf')]:
        spec = json.loads(subprocess.check_output(
            ['rustc', '-Zunstable-options', '--print', 'target-spec-json', '--target', base], env=env))
        spec.update({'os': 'dross', 'vendor': 'unknown', 'relocation-model': 'static',
                     'code-model': 'small', 'executables': True, 'has-thread-local': False,
                     'main-needs-argc-argv': True})
        spec.pop('metadata', None)
        if arch == 'x86_64':
            # Userspace has XSAVE context switching. Use the normal C float ABI,
            # rather than inheriting the freestanding kernel's soft-float ABI.
            spec.pop('rustc-abi', None)
            spec.pop('features', None)
        (OUT / f'{arch}-unknown-dross.json').write_text(json.dumps(spec, indent=2) + '\n')
    print(library)
    return library


if __name__ == '__main__':
    prepare()
