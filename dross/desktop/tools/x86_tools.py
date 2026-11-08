"""Disk tool entry points for the x86 Deck/Mac --six profile."""
from pathlib import PurePosixPath
import io
import tarfile

DISK = '/data/tools'
STATE = '/data/.six-tools'
SOURCE = '/data/src'
COMMANDS = {name: 'usr/local/bin/' + name for name in
            ['cargo', 'rustc', 'rustdoc', 'rust-analyzer']}
COMMANDS.update({name: 'usr/bin/' + name for name in
                 ['git', 'gcc', 'as', 'ld', 'ar', 'nm', 'ranlib', 'strip',
                  'objdump', 'readelf', 'make']})
COMMANDS['cc'] = 'usr/bin/gcc'


def wrapper(command):
    """Compiler libraries stay in compiler children, never in Cargo-run apps."""
    raw = COMMANDS[command]
    compiler = command in ('cc', 'gcc', 'as', 'ld', 'ar', 'nm', 'ranlib', 'strip', 'objdump', 'readelf')
    libraries = f'export LD_LIBRARY_PATH={DISK}/usr/lib:/lib:/usr/lib' if compiler else 'unset LD_LIBRARY_PATH'
    extra = f' --sysroot={DISK}/usr/local' if command in ('rustc', 'rustdoc') else f' --sysroot={DISK}' if command in ('cc', 'gcc') else ''
    return f'''#!/bin/sh
unset LD_PRELOAD
export PATH={DISK}/wrappers:/usr/local/bin:/usr/bin:/bin
{libraries}
export TMPDIR={STATE}/tmp
export CARGO_HOME={STATE}/cargo
export XDG_CACHE_HOME={STATE}/cache
export RUSTC={DISK}/wrappers/rustc
export RUSTDOC={DISK}/wrappers/rustdoc
export GCC_EXEC_PREFIX={DISK}/usr/lib/gcc/
export COMPILER_PATH={DISK}/usr/libexec/gcc/x86_64-alpine-linux-musl/15.2.0:{DISK}/usr/bin
export LIBRARY_PATH={DISK}/usr/lib
exec {DISK}/{raw}{extra} "$@"
'''.encode()


def prepare_data(tree):
    """Only the newly generated tree is written; original tool executables stay intact."""
    tools = tree / 'tools'
    for raw in set(COMMANDS.values()):
        resolved = (tools / raw).resolve(strict=True)
        if not resolved.is_relative_to(tools.resolve()) or not resolved.is_file():
            raise ValueError('tool escapes prepared tree: ' + raw)
    for name in ('tmp', 'cargo', 'cache'):
        (tree / '.six-tools' / name).mkdir(parents=True, exist_ok=True)
    directory = tools / 'wrappers'
    directory.mkdir(exist_ok=True)
    for command in COMMANDS:
        path = directory / command
        path.write_bytes(wrapper(command))
        path.chmod(0o755)


def root_links(names, taken):
    """Keep runtime files; expose raw resources and wrapped commands by their usual names."""
    links = {}
    # usr/local must be a directory so its bin can select wrappers, not raw Cargo.
    for child in sorted({'/'.join(name.split('/')[:3])
                         for name in names if name.startswith('usr/local/') and len(PurePosixPath(name).parts) >= 4}):
        if child in ('usr/local/bin', 'usr/local/sbin'):
            continue
        if child not in taken and not any(name.startswith(child + '/') for name in taken):
            links[child] = DISK + '/' + child
    for name in names:
        if str(PurePosixPath(name).parent) in ('usr/bin', 'usr/local/bin', 'usr/local/sbin') and name not in taken:
            command = PurePosixPath(name).name
            links[name] = DISK + ('/wrappers/' + command if command in COMMANDS else '/' + name)
    # Put the wrapped compiler commands ahead of any /usr/bin links in six-run's fixed PATH.
    for command in COMMANDS:
        name = 'usr/local/bin/' + command
        if name in taken:
            raise ValueError('profile tool command collides with runtime: ' + name)
        links[name] = DISK + '/wrappers/' + command
    return links


def git_config(source=SOURCE):
    if not source.startswith('/') or any(c in source for c in '\n\r\\"'):
        raise ValueError('source must be one absolute directory')
    # mkfs -d and root tar extraction preserve host uid1000. Trust only the
    # profile's configured generated project; do not chown the host checkout.
    return f'[safe]\n\tdirectory = {source}\n'.encode()


def configure_root(archive, links, source=SOURCE):
    """Add explicit directory/link headers and one exact Git trust rule."""
    existing = {member.name: member for member in archive.getmembers()}
    def directories(name):
        if name in ('', '.'):
            return
        directories(str(PurePosixPath(name).parent))
        if name in existing:
            if not existing[name].isdir():
                raise ValueError('non-directory tool parent: ' + name)
            return
        info = tarfile.TarInfo(name)
        info.type, info.mode = tarfile.DIRTYPE, 0o755
        archive.addfile(info)
        existing[name] = info
    for name, target in links.items():
        if name in existing:
            raise ValueError('tool link collides with runtime: ' + name)
        directories(str(PurePosixPath(name).parent))
        info = tarfile.TarInfo(name)
        info.type, info.linkname, info.mode = tarfile.SYMTYPE, target, 0o777
        archive.addfile(info)
        existing[name] = info
    if 'etc/gitconfig' in existing:
        raise ValueError('profile must not overwrite existing Git configuration')
    directories('etc')
    content = git_config(source)
    info = tarfile.TarInfo('etc/gitconfig')
    info.size = len(content)
    archive.addfile(info, io.BytesIO(content))
