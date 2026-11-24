#!/usr/bin/env python3
"""Prepare a private Rust library tree; never modify the installed toolchain."""
from contextlib import contextmanager
import json
import os
from pathlib import Path
import shutil
import stat
import subprocess
import tempfile

HERE = Path(__file__).resolve().parent
OUT = HERE / 'target'
VERSION = '1.99.1'
COMMIT = '58cf8f9c35b355199727627d07ae34a4e2846d67'


def remove_path(path):
    if path.is_symlink() or not path.is_dir():
        path.unlink()
    else:
        shutil.rmtree(path)


def write_changed(path, data, mode=None):
    """Leave identical outputs untouched; real changes get a fresh mtime."""
    if path.is_file() and not path.is_symlink() and path.read_bytes() == data:
        if mode is not None and stat.S_IMODE(path.stat().st_mode) != mode:
            path.chmod(mode)
            path.touch()
        return
    if mode is None and path.is_file() and not path.is_symlink():
        mode = stat.S_IMODE(path.stat().st_mode)
    if path.exists() or path.is_symlink():
        # Replacing a changed file also handles a previously read-only source;
        # it must not inherit the staging archive's potentially older mtime.
        remove_path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(data)
    if mode is not None:
        path.chmod(mode)


@contextmanager
def preserve_unchanged_mtime(path):
    """Let an external generator run while retaining equal file input metadata."""
    before = (path.read_bytes(), path.stat()) if path.is_file() and not path.is_symlink() else None
    yield
    if before and path.is_file() and not path.is_symlink():
        data, metadata = before
        if path.read_bytes() == data and stat.S_IMODE(path.stat().st_mode) == stat.S_IMODE(metadata.st_mode):
            os.utime(path, ns=(metadata.st_atime_ns, metadata.st_mtime_ns))


def publish_tree(source, destination, *, keep=None):
    """Publish a complete prepared tree, preserving unchanged file metadata.

    Callers serialize access to the destination. Symlinks are copied as links,
    never followed; keep(relative_path) preserves explicitly excluded outputs.
    """
    def publish(directory, output, relative):
        if output.is_symlink() or (output.exists() and not output.is_dir()):
            remove_path(output)
        output.mkdir(parents=True, exist_ok=True)
        entries = {entry.name: entry for entry in directory.iterdir()}
        for name, entry in entries.items():
            child = relative / name
            if keep and keep(child):
                continue
            target = output / name
            if entry.is_symlink():
                link = entry.readlink()
                if not target.is_symlink() or target.readlink() != link:
                    if target.exists() or target.is_symlink():
                        remove_path(target)
                    target.symlink_to(link)
            elif entry.is_dir():
                publish(entry, target, child)
            elif entry.is_file():
                write_changed(target, entry.read_bytes(), stat.S_IMODE(entry.stat().st_mode))
            else:
                raise ValueError(f'Unsupported prepared source type: {entry}')
        for target in output.iterdir():
            child = relative / target.name
            if target.name not in entries and not (keep and keep(child)):
                remove_path(target)
        mode = stat.S_IMODE(directory.stat().st_mode)
        if stat.S_IMODE(output.stat().st_mode) != mode:
            output.chmod(mode)

    publish(source, destination, Path())


def patch_library(source, library):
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
        'fs': 'mod dross; use dross as imp; pub(crate) use dross::error;',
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
    # Native slash paths are absolute at a root; they have no drive prefix.
    replace('std/src/sys/path/unix.rs',
            'cfg!(any(unix, target_os = "hermit", target_os = "wasi", target_os = "motor"))',
            'cfg!(any(unix, target_os = "hermit", target_os = "wasi", target_os = "motor", target_os = "dross"))')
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
    # The compiler requires the eh_personality item for `extern "C-unwind"`
    # calls (mlua's, for Stint's Lua scripts), also with panic=abort. Native
    # programs have no unwinder, so nothing calls it: an aborting stub, as
    # upstream gives MSVC and wasm.
    replace('std/src/sys/personality/mod.rs', '    any(target_env = "msvc", target_family = "wasm") => {',
            '    any(target_env = "msvc", target_family = "wasm", target_os = "dross") => {')
    replace('std/src/os/mod.rs', 'pub mod raw;',
            'pub mod raw;\n\n#[cfg(target_os = "dross")]\npub mod dross;')
    shutil.copytree(HERE / 'std', library / 'std', dirs_exist_ok=True)


def overlay_rustflags():
    """Salt Cargo's immutable build-std cache with the actual private overlay.

    Cargo can consider sysroot packages fresh despite changed overlay depfiles.
    The unused cfg changes only build identity, forcing an exact-source std.
    """
    import hashlib
    digest = hashlib.sha256(Path(__file__).read_bytes())
    for path in sorted((HERE / 'std').rglob('*')):
        if path.is_file():
            digest.update(str(path.relative_to(HERE)).encode()+b'\0')
            digest.update(path.read_bytes())
    return '--cfg=dross_std_overlay_' + digest.hexdigest()


def prepare():
    version = subprocess.check_output(['rustc', '-Vv'], text=True)
    if f'commit-hash: {COMMIT}' not in version or f'release: {VERSION}\n' not in version:
        raise SystemExit(f'Use Rust {VERSION} ({COMMIT}); the std overlay is version-specific.')
    sysroot = Path(subprocess.check_output(['rustc', '--print', 'sysroot'], text=True).strip())
    source = sysroot / 'lib/rustlib/src/rust/library'
    if not (source / 'std/src/lib.rs').exists():
        raise SystemExit('Install rust-src for the selected toolchain.')
    library = OUT / 'rust/library'
    OUT.mkdir(parents=True, exist_ok=True)
    # Compare complete final bytes, not the pristine intermediate that the
    # overlay replaces. Cargo otherwise sees std change on every preparation.
    with tempfile.TemporaryDirectory(prefix='.rust-prepare-', dir=OUT) as temporary:
        staged = Path(temporary) / 'library'
        patch_library(source, staged)
        publish_tree(staged, library)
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
        write_changed(OUT / f'{arch}-unknown-dross.json', (json.dumps(spec, indent=2) + '\n').encode())
    print(library)
    return library


if __name__ == '__main__':
    prepare()
