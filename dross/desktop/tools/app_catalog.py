#!/usr/bin/env python3
"""Dross's one application catalog, desktop/oscar/catalog.toml: what each platform ships, the launcher list it gets,
how each program is built, and the check that an image carries exactly that.

    app_catalog.py apps-conf PLATFORM [--with INPUT]   the launcher list PLATFORM's image carries
    app_catalog.py check PLATFORM DIR                  check a `cargo xtask image PLATFORM` output directory
    app_catalog.py check-log PLATFORM LOG              check what a booted launcher listed, from its serial log
    app_catalog.py table                               the inventory table, as in desktop/APPS.md
"""
from dataclasses import dataclass, field
from pathlib import Path
import argparse
import hashlib
import re
import io
import os
import struct
import subprocess
import sys
import tarfile
import tomllib

DESKTOP = Path(__file__).resolve().parents[1]
DROSS = DESKTOP.parent
CATALOG = DESKTOP / 'oscar/catalog.toml'
ARCHES = ('x86_64', 'aarch64', 'riscv64', 'i586', 'm68k')
# `folder` is the app's own data folder, written `folder:NAME` with NAME its data folder (a launcher from task #2056).
REACH = ('files', 'source', 'network', 'gpu', 'linux', 'audio', 'location', 'microphone', 'camera', 'bluetooth', 'wifi',
         'settings', 'resources', 'telemetry', 'picker', 'folder')
# Build inputs app data can come from: the player's own Quake id1 directory, and their Diablo II MPQ files.
DATA_INPUTS = ('quake-data', 'diablo2-data')
CAPABILITIES = ('gpu', 'vulkan', 'gl', 'network', 'audio', 'files', 'camera', 'microphone', 'location', 'bluetooth', 'linux', 'touch',
                'phone')
NATIVE_TARGET = {'x86_64': 'x86_64-unknown-none', 'aarch64': 'aarch64-unknown-none', 'riscv64': 'riscv64gc-unknown-none-elf',
                 'i586': 'i586-unknown-none', 'm68k': 'm68040-dross'}
LINUX_TARGET = {'x86_64': 'x86_64-unknown-linux-musl', 'aarch64': 'aarch64-unknown-linux-musl', 'riscv64': 'riscv64gc-unknown-linux-musl',
                'i586': 'i586-unknown-linux-musl'}
# The one `disk` entry that is not an app: the platform's Linux root (desktop_graph.linux_root) goes on its data disk at
# /disk/linux, with every Linux program it ships, rather than in its image.
LINUX_ROOT = 'linux-root'
PLATFORM_KEYS = {'arch', 'builder', 'provides', 'when', 'exceptions', 'ship-exception', 'disk'}
TOOL_KEYS = {'builder', 'out', 'files', 'links'}
TEST_KEYS = {'name', 'program', 'runs', 'size', 'reach'}
APP_KEYS = {'name', 'program', 'runs', 'size', 'reach', 'helpers', 'needs', 'uses', 'data', 'grants', 'values', 'listed', 'on'}
HEADER = ('# What the launcher can start: COMMAND PROGRAM native|linux WIDTHxHEIGHT REACH NAME...\n'
          '# Generated from desktop/oscar/catalog.toml for this platform by desktop/tools/app_catalog.py; edit the catalog.\n')


def protocol_version():
    """The window protocol's version: programs live in /oscar/bin/VERSION/."""
    import re
    return re.search(r'pub const VERSION: u16 = (\d+);', (DESKTOP / 'core/src/protocol.rs').read_text())[1]


@dataclass(frozen=True)
class Entry:
    """One app as a platform ships it."""
    id: str
    name: str
    program: str
    runs: str
    size: str
    reach: tuple
    helpers: tuple
    listed: bool = True
    folder: str | None = None

    def line(self):
        reach = ','.join(f'folder:{self.folder}' if word == 'folder' else word for word in self.reach)
        return f"{self.id} {self.program} {self.runs} {self.size} {reach or '-'} {self.name}"


@dataclass
class Platform:
    name: str
    arch: str
    entries: list
    provides: tuple = ()
    excluded: dict = field(default_factory=dict)

    grants: list = field(default_factory=list)
    values: dict = field(default_factory=dict)
    disk: tuple = ()

    @property
    def linux_on_disk(self):
        """Whether its Linux root is on its data disk (`disk` names LINUX_ROOT) rather than in its image."""
        return LINUX_ROOT in self.disk

    @property
    def disk_programs(self):
        """The programs it keeps on its disk rather than in its image (`disk`): those of the apps it names there, and,
        where its Linux root is on the disk, every Linux program, which runs only with that root. The image lists the
        apps, and ship.py --missing puts the programs there."""
        on_disk = lambda entry, name: entry.id in self.disk or (self.linux_on_disk and (
            (name == entry.program and entry.runs == 'linux') or name in LINUX_CARGO))
        names = {name for entry in self.entries for name in (entry.program, *entry.helpers)}
        kept = {name for entry in self.entries for name in (entry.program, *entry.helpers) if not on_disk(entry, name)}
        return {name for entry in self.entries for name in (entry.program, *entry.helpers)
                if on_disk(entry, name)} & self.programs & names - kept

    @property
    def programs(self):
        """Every module the apps need: their programs and helpers. A Linux helper ships only where Linux programs run."""
        return {name for entry in self.entries for name in (entry.program, *entry.helpers)
                if name == entry.program or name not in LINUX_CARGO or 'linux' in self.provides}

    @property
    def grant_files(self):
        """{module: source file} for every grant of the apps it ships."""
        return {grant.module: grant.file for grant in self.grants}

    def launcher_grants(self, prefix='@module/'):
        """The launcher's init.conf words that give each app its grants, from boot modules or, with another prefix such
        as '@/usr/share/dross/apps/', from root files."""
        return ' '.join(f'{prefix}{grant.module}=grant/{grant.program}/{grant.name}' for grant in self.grants)

    def launcher_values(self):
        return ' '.join(f'%{key}={value}' for key, value in sorted(self.values.items()))

    def launcher_conf(self):
        """The same for a session that starts the launcher itself (rv-desktop): `grant MODULE NAME` and `value KEY VALUE`
        lines, as the `launcher-grants` module."""
        return (''.join(f'grant {g.module} grant/{g.program}/{g.name}\n' for g in self.grants)
                + ''.join(f'value {k} {v}\n' for k, v in sorted(self.values.items()))).encode()


@dataclass(frozen=True)
class Grant:
    module: str
    file: Path
    program: str
    name: str


def load(path=CATALOG):
    catalog = tomllib.loads(Path(path).read_text())
    problems = validate(catalog)
    if problems:
        raise ValueError(f'{path}: ' + '; '.join(problems))
    return catalog


# The desktop's own parts, which init runs as services and the launcher doesn't list.
DESKTOP_PARTS = ('tray', 'settingsd', 'resources', 'telemetryd', 'file-chooser')
# Of those, the ones the launcher starts itself, from its programs pack (desktop_graph.launcher_packs), not init.
LAUNCHER_PARTS = ('file-chooser',)


def validate(catalog):
    problems = []
    apps, platforms = catalog.get('apps', {}), catalog.get('platforms', {})
    programs, grant_files = {}, {}
    for app, spec in apps.items():
        unknown = set(spec) - APP_KEYS
        if unknown:
            problems.append(f'{app}: unknown keys {sorted(unknown)}')
        for key in ['name', 'program', 'runs']:
            if not isinstance(spec.get(key), str):
                problems.append(f'{app}: needs {key}')
        if spec.get('listed', True) and not isinstance(spec.get('size'), str):
            problems.append(f'{app}: needs size')
        if spec.get('runs') not in ('native', 'linux'):
            problems.append(f'{app}: runs is native or linux')
        if spec.get('program') in programs:
            problems.append(f'{app}: program {spec["program"]} is also {programs[spec["program"]]}')
        programs[spec.get('program')] = app
        for arch, override in spec.get('on', {}).items():
            if arch not in ARCHES or set(override) - {'runs', 'reach', 'helpers'}:
                problems.append(f'{app}: on.{arch} may only change runs, reach and helpers')
        for reach in [spec.get('reach', []), *[o.get('reach', []) for o in spec.get('on', {}).values()]]:
            if set(reach) - set(REACH) or len(reach) != len(set(reach)):
                problems.append(f'{app}: reach is some of {", ".join(REACH)}')
        for key in ['needs', 'uses']:
            if set(spec.get(key, [])) - set(CAPABILITIES):
                problems.append(f'{app}: {key} names a capability outside {", ".join(CAPABILITIES)}')
        for name, grant in spec.get('grants', {}).items():
            module = grant.get('module', '') if isinstance(grant, dict) else ''
            if not re.fullmatch(r'[A-Za-z0-9._-]{1,60}', module) or not (DROSS / grant.get('file', '')).is_file():
                problems.append(f'{app}: grant {name} needs a module name and an existing file')
            elif grant_files.setdefault(module, grant['file']) != grant['file']:
                problems.append(f'{app}: grant module {module} names two files')
        for key, value in spec.get('values', {}).items():
            if not re.fullmatch(r'[a-z0-9-]+', key) or not isinstance(value, str) or not value or ' ' in value:
                problems.append(f'{app}: value {key} needs a plain name and a value without spaces')
        data = spec.get('data')
        if data is not None:
            # A folder with something put in it, or one alone, for what the app makes (Photobooth's strips).
            seeded = set(data) == {'folder', 'from', 'into'}
            if (not (seeded or set(data) == {'folder'}) or not re.fullmatch(r'[A-Z][A-Za-z0-9 ]*', str(data['folder']))
                    or seeded and (data['into'].startswith('/') or '..' in data['into'].split('/')
                                   or not (data['from'] in DATA_INPUTS or (DROSS / data['from']).exists()
                                           or data['from'].startswith('desktop/target/')))):
                problems.append(f'{app}: data is {{ folder = Name }}, or {{ folder = Name, from = a repository path or '
                                f'{", ".join(DATA_INPUTS)}, into = a relative path }}')
        for reach in [spec.get('reach', []), *[o.get('reach', []) for o in spec.get('on', {}).values()]]:
            if 'folder' in reach and ('files' in reach or not data):
                problems.append(f'{app}: folder is its data folder, and goes without files')
        if spec.get('grants') and app not in catalog.get('transitional', {}):
            problems.append(f'{app}: boot-image Memory grants are transitional; record why under [transitional]')
        if not spec.get('listed', True) and app not in DESKTOP_PARTS:
            problems.append(f'{app}: only desktop parts are unlisted')
    for name, spec in catalog.get('tests', {}).items():
        if set(spec) - TEST_KEYS or not all(isinstance(spec.get(k), str) for k in ('name', 'program', 'size')):
            problems.append(f'test {name}: needs name, program and size; keys are {", ".join(sorted(TEST_KEYS))}')
        if spec.get('runs') not in ('native', 'linux'):
            problems.append(f'test {name}: runs is native or linux')
        if set(spec.get('reach', [])) - set(REACH) or 'folder' in spec.get('reach', []):
            problems.append(f'test {name}: reach is some of {", ".join(r for r in REACH if r != "folder")}')
        if spec.get('program') in programs or name in apps:
            problems.append(f'test {name}: its id and program are not an app\'s')
    for name, reason in catalog.get('transitional', {}).items():
        if (name not in apps and name != 'fonts') or not isinstance(reason, str) or len(reason) < 20:
            problems.append(f'transitional {name}: an app (or fonts) and why')
    for name, tool in catalog.get('tools', {}).items():
        if set(tool) - TOOL_KEYS or not (DROSS / tool.get('builder', '')).is_file() or not tool.get('files'):
            problems.append(f'tool {name}: needs a builder that is a file and files; keys are {", ".join(sorted(TOOL_KEYS))}')
        for place in [*tool.get('files', {}).values(), *tool.get('links', {})]:
            if not place.startswith('/') or '..' in place.split('/'):
                problems.append(f'tool {name}: {place} is not an absolute place in the root')
    for name, platform in platforms.items():
        if platform.get('arch') not in ARCHES:
            problems.append(f'{name}: arch is one of {", ".join(ARCHES)}')
        if not (DROSS / platform.get('builder', '')).is_file():
            problems.append(f'{name}: builder {platform.get("builder")} is not a file')
        if set(platform.get('provides', [])) - set(CAPABILITIES):
            problems.append(f'{name}: provides names an unknown capability')
        if set(platform.get('when', {})) - set(platform.get('provides', [])) or set(platform) - PLATFORM_KEYS:
            problems.append(f'{name}: `when` names capabilities it provides, and keys are {", ".join(sorted(PLATFORM_KEYS))}')
        exceptions = platform.get('exceptions', {})
        for app in platform.get('disk', []):
            if app == LINUX_ROOT:
                if 'linux' not in platform.get('provides', []):
                    problems.append(f'{name}: disk names {LINUX_ROOT}, and it does not provide linux')
            elif app not in apps or app in exceptions:
                problems.append(f'{name}: disk names {app}, which it does not ship')
        for app, exception in exceptions.items():
            if app not in apps:
                problems.append(f'{name}: exception for {app}, which is not in the catalog')
            if not isinstance(exception.get('reason'), str) or len(exception['reason']) < 20:
                problems.append(f'{name}: exception for {app} needs a reason')
            if set(exception) - {'reason', 'unless'}:
                problems.append(f'{name}: exception for {app} has unknown keys')
        # An app that needs what the platform lacks has to say why it isn't there.
        for app, spec in apps.items():
            runs = spec.get('on', {}).get(platform.get('arch'), {}).get('runs', spec.get('runs'))
            needs = set(spec.get('needs', [])) | ({'linux'} if runs == 'linux' else set())
            lacking = needs - set(platform.get('provides', []))
            if lacking and app not in exceptions:
                problems.append(f'{name}: {app} needs {", ".join(sorted(lacking))}, which it lacks, and has no exception')
    return problems


def platform(name, inputs=(), catalog=None):
    """What `name` ships: its entries, in catalog order, and the apps it leaves out with their reasons. `inputs` are the
    optional build inputs given (such as `browser`)."""
    catalog = catalog or load()
    spec = catalog['platforms'].get(name)
    if spec is None:
        raise ValueError(f'{name} is not a platform in {CATALOG.name}: {", ".join(catalog["platforms"])}')
    arch = spec['arch']
    result = Platform(name, arch, [], tuple(spec.get('provides', [])), disk=tuple(spec.get('disk', [])))
    for app, app_spec in catalog['apps'].items():
        exception = spec.get('exceptions', {}).get(app)
        if exception and exception.get('unless') in inputs:
            exception = None
        if exception:
            result.excluded[app] = exception['reason']
            continue
        override = app_spec.get('on', {}).get(arch, {})
        result.entries.append(Entry(app, app_spec['name'], app_spec['program'], override.get('runs', app_spec['runs']),
                                    app_spec.get('size', '-'), tuple(override.get('reach', app_spec.get('reach', []))),
                                    tuple(override.get('helpers', app_spec.get('helpers', []))), app_spec.get('listed', True),
                                    folder=app_spec.get('data', {}).get('folder')))
        for grant_name, grant in app_spec.get('grants', {}).items():
            result.grants.append(Grant(grant['module'], DROSS / grant['file'], app_spec['program'], grant_name))
        result.values.update(app_spec.get('values', {}))
    return result


def load_grant_files():
    """{module: source file} of every app's grants, on any platform."""
    return {grant['module']: DROSS / grant['file'] for spec in load()['apps'].values() for grant in spec.get('grants', {}).values()}


def tree_data(name, catalog=None):
    """{path in the user's files: file in this tree} of the data every app `name` ships takes from the tree (not from a
    build input such as the player's own Quake data): what an image carries to put into a data disk that lacks it."""
    catalog = catalog or load()
    found = {}
    for entry in platform(name, catalog=catalog).entries:
        data = catalog['apps'][entry.id].get('data')
        if not data or 'from' not in data or data['from'] in DATA_INPUTS:
            continue
        source = DROSS / data['from']
        target = Path(data['folder']) / data['into']
        if source.is_dir():
            found.update({str(target / p.relative_to(source)): p for p in sorted(source.rglob('*')) if p.is_file()})
        else:
            found[str(target)] = source
    return found


def install_data(name, files, inputs, catalog=None):
    """Installs the data of every app `name` ships into `files`, the root of the user's files on a disk a builder makes:
    each into its folder (`Quake/id1/pak0.pak`). `inputs` maps a DATA_INPUTS name to its directory; data from an input
    not given is left out. Returns the paths written, relative to `files`."""
    import shutil
    catalog = catalog or load()
    written = []
    done = set()
    for entry in platform(name, catalog=catalog).entries:
        data = catalog['apps'][entry.id].get('data')
        if not data or 'from' not in data or (data['folder'], data['into']) in done:
            continue
        done.add((data['folder'], data['into']))
        source = inputs.get(data['from']) if data['from'] in DATA_INPUTS else DROSS / data['from']
        if source is None:
            continue
        source, target = Path(source), Path(files) / data['folder'] / data['into']
        target.parent.mkdir(parents=True, exist_ok=True)
        if source.is_dir():
            shutil.copytree(source, target, dirs_exist_ok=True)
            written += [str(p.relative_to(files)) for p in sorted(target.rglob('*')) if p.is_file()]
        else:
            shutil.copy2(source, target)
            written.append(str(target.relative_to(files)))
    return written


def apps_conf(name, inputs=(), catalog=None):
    """The launcher list for platform `name`: every listed app it ships."""
    shipped = platform(name, inputs, catalog)
    return (HEADER + ''.join(entry.line() + '\n' for entry in shipped.entries if entry.listed)).encode()


def test_entry(name, catalog=None):
    """A test program's line for the launcher's list: `test` keeps it off what the user sees."""
    spec = (catalog or load()).get('tests', {}).get(name)
    if spec is None:
        raise ValueError(f'{name} is not a test in {CATALOG.name}')
    return Entry(name, spec['name'], spec['program'], spec['runs'], spec['size'], (*spec.get('reach', []), 'test'), ())


def entries(text):
    return [line.split() for line in text.decode().splitlines() if line and not line.startswith('#')]


def record(name, programs, source, protocol, inputs=()):
    """What an image's apps are, for its build record (/etc/dross-build.json, apps-manifest.json)."""
    shipped = platform(name, inputs)
    missing = shipped.programs - programs.keys()
    if missing:
        raise ValueError('catalog has no program/helper: ' + ', '.join(sorted(missing)))
    text = apps_conf(name, inputs)
    return {'source_sha': source, 'protocol': str(protocol), 'platform': name, 'arch': shipped.arch,
            'apps': [entry.id for entry in shipped.entries], 'excluded': shipped.excluded,
            'catalog_sha256': hashlib.sha256(text).hexdigest(),
            'programs': {n: {'bytes': len(d), 'sha256': hashlib.sha256(d).hexdigest()} for n, d in sorted(programs.items())
                         if n in shipped.programs}}


# The launcher list a bare architecture gets, for test images that name an architecture rather than a platform.
ARCH_PLATFORM = {'x86_64': 'deck', 'riscv64': 'five', 'aarch64': 'aarch64'}


def catalog(arch='x86_64', *, native_gpu=False):
    """The launcher list for `arch`'s reference platform. With native_gpu (AArch64 only), the native-GPU regression
    image's list: with its wgpudraw check program on the AGX."""
    if native_gpu and arch != 'aarch64':
        raise ValueError('native GPU catalog requires aarch64')
    if arch not in ARCH_PLATFORM:
        raise ValueError('unsupported desktop architecture')
    text = apps_conf(ARCH_PLATFORM[arch]).decode()
    if native_gpu:
        text += 'wgpudraw oscar-wgpudraw native 480x320 gpu 3D\n'
    return text.encode()


def manifest(programs, source, protocol, arch='x86_64', *, native_gpu=False):
    """A test image's record for catalog(arch, native_gpu): every program and helper it names must be in `programs`."""
    text = catalog(arch, native_gpu=native_gpu)
    rows = entries(text)
    shipped = platform(ARCH_PLATFORM[arch])
    helpers = {entry.program: entry.helpers for entry in shipped.entries}
    required = {row[1] for row in rows}
    for row in rows:
        required.update(helpers.get(row[1], ()))
    missing = required - programs.keys()
    if missing:
        raise ValueError('catalog has no program/helper: ' + ', '.join(sorted(missing)))
    # Hardware-only: it asks for the GPU and has no way without one. An app whose catalog `uses` names the GPU (the
    # browser renders on the CPU) runs either way.
    with_cpu_path = {spec['program'] for spec in load()['apps'].values() if 'gpu' in spec.get('uses', {})}
    hardware = {row[1] for row in rows if 'gpu' in row[4].split(',') and row[1] not in with_cpu_path}
    apps = {row[1] for row in rows}
    return {'source_sha': source, 'protocol': str(protocol), 'arch': arch, 'apps': sorted(apps),
            'hardware_only_apps': sorted(hardware), 'software_apps': sorted(apps - hardware),
            'catalog_sha256': hashlib.sha256(text).hexdigest(),
            'programs': {n: {'bytes': len(d), 'sha256': hashlib.sha256(d).hexdigest()} for n, d in programs.items()}}


# How each program is built: one source and one set of features for every architecture. The architectures differ only
# in target and toolchain: C in native libraries goes through Zig (cc-native*), and RISC-V builds without debug
# info, to fit the Unmatched's RAM root.
NATIVE_CARGO = {
    'oscar-scrawl': ['-p', 'oscar-scrawl', '--features', 'app', '--bin', 'oscar-scrawl'],
    'oscar-notepad': ['-p', 'oscar-notepad', '--features', 'app', '--bin', 'oscar-notepad'],
    'oscar-six': ['-p', 'oscar-six', '--features', 'app', '--bin', 'oscar-six'],
    'oscar-lichess': ['-p', 'oscar-lichess', '--no-default-features', '--features', 'app', '--bin', 'oscar-lichess'],
    'oscar-lichess-public-probe': ['-p', 'oscar-lichess', '--no-default-features', '--features', 'app', '--bin', 'oscar-lichess-public-probe'],
    'oscar-webb3': ['-p', 'oscar-webb3', '--no-default-features', '--features', 'app', '--bin', 'oscar-webb3'],
    'oscar-chat-gui': ['-p', 'oscar-chat', '--no-default-features', '--features', 'gui', '--bin', 'oscar-chat-gui'],
    'oscar-controls': ['-p', 'oscar-ui-native', '--features', 'native', '--bin', 'oscar-controls'],
    'oscar-terminal': ['-p', 'oscar-trash', '--features', 'app', '--bin', 'oscar-terminal'],
    'oscar-tray': ['-p', 'oscar-tray', '--features', 'native', '--bin', 'oscar-tray'],
    'oscar-settingsd': ['-p', 'oscar-settingsd', '--features', 'native', '--bin', 'oscar-settingsd'],
    'oscar-resourced': ['-p', 'oscar-resources', '--features', 'native', '--bin', 'oscar-resourced'],
    'oscar-resource-monitor': ['-p', 'oscar-resource-monitor', '--features', 'app', '--bin', 'oscar-resource-monitor'],
    'oscar-telemetryd': ['-p', 'oscar-resource-monitor', '--features', 'native', '--bin', 'oscar-telemetryd'],
    'oscar-file-chooser': ['-p', 'oscar-file-chooser', '--features', 'native', '--bin', 'oscar-file-chooser'],
    'oscar-native-supervisor': ['-p', 'oscar-native-supervisor', '--features', 'native', '--bin', 'oscar-native-supervisor'],
    'oscar-gps': ['-p', 'oscar-gps', '--features', 'app', '--bin', 'oscar-gps'],
    'oscar-camera-view': ['-p', 'oscar-camera-view', '--features', 'app', '--bin', 'oscar-camera-view'],
    'oscar-photobooth': ['-p', 'oscar-photobooth', '--features', 'app', '--bin', 'oscar-photobooth'],
    'oscar-settings': ['-p', 'oscar-settings', '--features', 'app', '--bins'],
    'oscar-recorder': ['-p', 'oscar-recorder', '--features', 'app', '--bin', 'oscar-recorder'],
    'oscar-rag': ['-p', 'oscar-rag', '--no-default-features', '--features', 'app', '--bin', 'oscar-rag'],
}
LINUX_CARGO = {
    'oscar-term': ['-p', 'oscar-term', '--features', 'oscar-term/app', '--bin', 'oscar-term'],
    'six-run': ['-p', 'six-run', '--features', 'app', '--bin', 'six-run'],
}
CC = {'aarch64': 'cc-native-aarch64', 'riscv64': 'cc-native-rv64', 'i586': 'cc-native-i586'}


def linux_directory(arch):
    """Where Linux programs land. RISC-V keeps its own Cargo target, shared with rv64/cohort.py."""
    return DESKTOP / 'target/rv64-linux' if arch == 'riscv64' else DESKTOP / 'target'


def linux_environment(arch):
    key = 'CARGO_TARGET_' + LINUX_TARGET[arch].upper().replace('-', '_')
    flags = '-C link-self-contained=yes' + ('' if arch == 'x86_64' else ' -C target-feature=+crt-static')
    environment = {f'{key}_LINKER': 'rust-lld', f'{key}_RUSTFLAGS': flags}
    if arch == 'riscv64':
        environment['CARGO_TARGET_DIR'] = str(linux_directory(arch))
    return environment


# The q800's pinned compiler and patched LLVM: m68k/toolchain/llvm.py builds the dylib and rustc-wrapper.sh loads it.
M68K_TOOLCHAIN = 'nightly-2026-12-12'


def native_target(arch):
    """cargo's arguments that choose `arch`'s native target; what is built lands in target/NATIVE_TARGET[arch].
    Rust has no 32-bit x86 target without an operating system: i586's is i586/i586-unknown-none.json (i586/README.md),
    and cargo builds core and alloc for it with the programs, which takes native_environment's RUSTC_BOOTSTRAP.
    The 68040 target is a json target spec too, built with the pinned nightly and its patched LLVM (m68k/README.md)."""
    if arch == 'i586':
        return ['-Zjson-target-spec', '-Zbuild-std=core,alloc,compiler_builtins', '-Zbuild-std-features=compiler-builtins-mem',
                '--target', str(DROSS / 'i586/i586-unknown-none.json')]
    if arch == 'm68k':
        return ['-Zjson-target-spec', '-Zbuild-std=core,alloc', '-Zbuild-std-features=compiler-builtins-mem',
                '--target', str(DROSS / 'm68k/toolchain/m68040-dross.json')]
    return ['--target', NATIVE_TARGET[arch]]


def native_environment(arch):
    if arch == 'm68k':
        # The caller supplies the q800 link objects and target directory (build-shared.sh); these select the pinned
        # compiler and make rustc load the matching patched LLVM dylib.
        return {'RUSTUP_TOOLCHAIN': M68K_TOOLCHAIN,
                'RUSTC_WRAPPER': str(DROSS / 'm68k/toolchain/rustc-wrapper.sh')}
    unstable = {'RUSTC_BOOTSTRAP': '1'} if arch == 'i586' else {}
    if arch not in CC:
        return unstable  # x86_64's compiler is in dross/.cargo/config.toml.
    target = NATIVE_TARGET[arch].replace('-', '_')
    return {**unstable, f'CC_{target}': str(DESKTOP / 'tools' / CC[arch]), f'AR_{target}': str(DESKTOP / 'tools/ar-native')}


def native_output(program, arch, environment=None):
    """Where cargo puts a native desktop program: the caller's CARGO_TARGET_DIR if it sets one (q800 reuses build-shared's
    tree), else the desktop workspace's target directory."""
    root = Path((environment or {}).get('CARGO_TARGET_DIR') or os.environ.get('CARGO_TARGET_DIR') or (DESKTOP / 'target'))
    return root / NATIVE_TARGET[arch] / 'release' / program


@dataclass
class Recipe:
    command: list  # run from dross/
    environment: dict
    output: Path


LADYBIRD_PROGRAMS = ('oscar-ladybird', *('oscar-ladybird-' + name for name in (
    'compositor', 'request-server', 'image-decoder', 'web-content',
    'media-server', 'audio-server', 'video-decoder', 'web-rtc')))


def desktop_recipe(program, arguments, arch, environment=None):
    """How an image's own native program (`desktop`'s arguments: `-p PACKAGE ... --bin PROGRAM`) is built for `arch`."""
    cargo = ['cargo', 'build', '--locked', '--manifest-path', 'desktop/Cargo.toml', '--release']
    debug = ['--config', 'profile.release.debug=0'] if arch == 'riscv64' else []
    return Recipe(cargo + debug + [*native_target(arch), *arguments], native_environment(arch),
                  native_output(program, arch, environment))


def recipe(program, arch, environment=None):
    """How `program` is built for `arch`, and where it lands. None for a program supplied as a build input."""
    cargo = ['cargo', 'build', '--locked', '--manifest-path', 'desktop/Cargo.toml', '--release']
    debug = ['--config', 'profile.release.debug=0'] if arch == 'riscv64' else []
    if program in NATIVE_CARGO:
        return desktop_recipe(program, NATIVE_CARGO[program], arch, environment)
    if program in LINUX_CARGO:
        return Recipe(cargo + ['--target', LINUX_TARGET[arch], *LINUX_CARGO[program]], linux_environment(arch),
                      linux_directory(arch) / LINUX_TARGET[arch] / 'release' / program)
    if program == 'oscar-doom':
        environment = {'DROSS_LINUX_ARCH': arch}
        if arch == 'riscv64':
            environment['CARGO_TARGET_DIR'] = str(linux_directory(arch))
        return Recipe(['sh', 'desktop/doom/build-musl.sh'], environment,
                      linux_directory(arch) / LINUX_TARGET[arch] / 'release/oscar-doom')
    if program == 'oscar-python':
        return Recipe([sys.executable, 'user/python/build.py', arch], {},
                      DROSS / 'target/micropython/cargo' / NATIVE_TARGET[arch] / 'release/oscar-python')
    if program == 'oscar-quake':
        # Native on every architecture; it loads the platform's driver module, so it needs no Mesa build.
        return Recipe([sys.executable, 'desktop/quake/build-native.py', '--arch', arch], {},
                      DROSS / f'toolchain/target/build/{arch}-unknown-dross/release/oscar-quake')
    if program == 'oscar-diablo2':
        return Recipe([sys.executable, 'desktop/diablo2/build-native.py', '--arch', arch], {},
                      DROSS / f'toolchain/target/build/{arch}-unknown-dross/release/oscar-diablo2')
    if program == 'oscar-browser-window':
        return None
    if program in LADYBIRD_PROGRAMS:
        # One native build produces the browser and its independently restartable
        # helpers. Shared recipes are deduplicated by build() and verified by the
        # source/output cache when ship.py requests individual helper programs.
        return Recipe([sys.executable, 'desktop/ladybird/build.py', '--arch', arch], {},
                      DESKTOP / f'ladybird/target/runtime-js/cargo/{arch}-unknown-dross/release/{program}')
    if program == 'oscar-gpuhang':
        # A native GPU program, built as the compositor is, for the platform's driver module.
        return Recipe([sys.executable, 'toolchain/build.py', '--arch', arch, str(DESKTOP / 'gpu/Cargo.toml'), '--bin', program], {},
                      DROSS / f'toolchain/target/build/{arch}-unknown-dross/release/{program}')
    if program == 'audio-check':
        # A test program of the system's own workspace (user/service-check).
        return Recipe(['cargo', 'build', '--locked', '--release', *debug, *native_target(arch), '-p', 'service-check',
                       '--bin', program], native_environment(arch), DROSS / 'target' / NATIVE_TARGET[arch] / 'release' / program)
    raise ValueError(f'no recipe builds {program} for {arch}')


def build(name, environment=None, inputs=None, run=subprocess.run, toolkit=None, desktop=None):
    """Builds every program platform `name` ships; returns {program: path}. `inputs` maps a program supplied from
    outside (the browser) to its file; `environment` is added to each step's (and overrides its defaults).

    With `toolkit`, a directory, the platform's native desktop programs (NATIVE_CARGO's, and `desktop`'s, {program: its
    cargo arguments}: the image's own, such as the session and the launcher) are built in one cargo invocation and
    linked against one shared toolkit in that directory (desktop/tools/toolkit.py), where their paths are, and
    TOOLKIT's, the toolkit itself. Without `toolkit`, statically linked builds (the q800), `desktop`'s programs are built
    each with its own cargo invocation as the catalog's native programs are."""
    environment = environment or {}
    inputs = inputs or {}
    shipped = platform(name, {'browser'} if 'oscar-browser-window' in inputs else ())
    done, paths = set(), {}

    def run_step(step):
        key = (tuple(step.command), tuple(sorted({**step.environment, **environment}.items())))
        if key not in done:
            run(step.command, cwd=DROSS, check=True, env={**os.environ, **step.environment, **environment})
            done.add(key)
        paths[step.output.name] = step.output

    if toolkit is not None:
        import toolkit as shared
        linked = {program: NATIVE_CARGO[program] for program in shipped.programs if program in NATIVE_CARGO}
        linked.update(desktop or {})
        paths.update(shared.build(shipped.arch, linked, toolkit, environment, run))
    else:
        for program, arguments in sorted((desktop or {}).items()):
            step = desktop_recipe(program, arguments, shipped.arch, environment)
            key = (tuple(step.command), tuple(sorted({**step.environment, **environment}.items())))
            if key not in done:
                run(step.command, cwd=DROSS, check=True, env={**os.environ, **step.environment, **environment})
                done.add(key)
            paths[program] = step.output
    for program in sorted(shipped.programs - set(paths)):
        step = recipe(program, shipped.arch, environment)
        if step is None:
            if program not in inputs:
                raise ValueError(f'{program} is a build input: pass it')
            paths[program] = Path(inputs[program]).resolve()
            continue
        run_step(step)
    return paths


# The shared toolkit's file among build()'s programs with `toolkit` (desktop/tools/toolkit.py), its module in an image.
TOOLKIT = 'oscar-toolkit'


# Programs a build script makes from this tree alone, for any architecture: ship.py runs their recipes as they are.
SCRIPT_BUILT = ('oscar-doom', 'oscar-python')


def ship_programs(arch='x86_64'):
    """tools/ship.py's table for a machine's architecture: program -> (cargo arguments, a build script, or None if
    another step builds it; the directory it lands in), for every program the catalog ships on that architecture; and
    {program: why} for those ship.py can't build there (it runs build scripts only for x86_64)."""
    table, unbuilt = {}, {}
    catalog = load()
    # What a platform ships with its optional inputs too (hallow's native Quake with `agx`): ship.py may send any of it.
    inputs = {e['unless'] for spec in catalog['platforms'].values() for e in spec.get('exceptions', {}).values() if 'unless' in e}
    names = set().union(*[platform(n, inputs, catalog).programs for n, spec in catalog['platforms'].items() if spec['arch'] == arch])
    # And the test programs (ship.py --test).
    names |= {spec['program'] for spec in catalog.get('tests', {}).values()}
    for program in sorted(names):
        step = recipe(program, arch)
        if step is None:
            unbuilt[program] = 'a build input of the image (desktop/APPS.md)'
            continue
        command = step.command
        if command[:2] == ['cargo', 'build'] and '--manifest-path' not in command:
            # The system's own workspace (audio-check, in user/service-check): ship.py runs the recipe from dross/,
            # where cargo finds that workspace; its desktop arguments would name a package the desktop hasn't.
            table[program] = (step, step.output.parent)
        elif command[:2] == ['cargo', 'build']:
            arguments = tuple(command[command.index('--release') + 1:])
            arguments = arguments[2:] + arguments[:2]  # ship.py's order: package first, then --target
            table[program] = (arguments, step.output.parent)
        elif command[0] == sys.executable and '--arch' in command:
            # A script told its architecture (desktop/quake/build-native.py): ship.py runs it with its arguments.
            table[program] = ((DROSS / command[1], *command[2:]), step.output.parent)
        elif arch != 'x86_64' and program in SCRIPT_BUILT:
            # The recipe itself, which ship.py runs as it is.
            table[program] = (step, step.output.parent)
        elif arch != 'x86_64':
            script = command[1] if command[0] in ('sh', sys.executable) else command[0]
            unbuilt[program] = f'built by {script} in the {arch} image builder; ship.py runs build scripts for x86_64 only'
        elif program == 'oscar-doom':
            table[program] = (None, step.output.parent)
        else:
            script = command[1] if command[0] in ('sh', sys.executable) else command[0]
            table[program] = (DROSS / script, step.output.parent)
    # Built by another step: after the programs whose scripts make them.
    return dict(sorted(table.items(), key=lambda item: item[1][0] is None)), unbuilt


def image_apps(name):
    """For an image a builder outside `cargo xtask image` makes (`image` in the catalog, the phones): the listed apps'
    programs in the launcher's order, and every program it carries: not those it keeps on its disk."""
    shipped = platform(name)
    return [e.program for e in shipped.entries if e.listed], sorted(shipped.programs - shipped.disk_programs)


# Reading images.

def bundle_entries(path):
    """{name: bytes} from a DROSSRV1 bundle (rv64/pack.py), deflated (DROSSRZ1, the phones') or not, or from the
    DROSSBND bundle inside an x86 DROSS.EFI."""
    data = Path(path).read_bytes()
    if data[:8] in (b'DROSSRV1', b'DROSSRZ1'):
        sys.path.insert(0, str(DROSS / 'rv64'))
        from pack import unpack
        return unpack(data)
    at = data.find(b'DROSSBND')
    if at < 0:
        raise ValueError(f'{path}: no module bundle')
    at += 8
    result = {}
    while True:
        (length,) = struct.unpack_from('<H', data, at)
        at += 2
        if length == 0:
            return result
        name = data[at:at + length].decode()
        (size,) = struct.unpack_from('<Q', data, at + length)
        at += length + 8
        result[name] = data[at:at + size]
        at += size


def image_entries(directory):
    directory = Path(directory)
    for name in ['desktop.bundle', 'image/desktop.bundle', 'boot.bundle', 'image/boot.bundle', 'DROSS.EFI', 'image/native.bundle']:
        if (directory / name).is_file():
            return bundle_entries(directory / name)
    raise ValueError(f'{directory}: no desktop.bundle, DROSS.EFI or native.bundle')


def tools(name, catalog=None):
    """The command-line tools a platform's root carries: every [tools] entry where it provides `linux`."""
    catalog = catalog or load()
    return catalog.get('tools', {}) if 'linux' in catalog['platforms'][name].get('provides', []) else {}


def tool_places(name, catalog=None):
    """{place in the root, without its leading /: None for a file, or a link's target} for the platform's tools."""
    places = {}
    for tool in tools(name, catalog).values():
        places.update({place.lstrip('/'): None for place in tool['files'].values()})
        places.update({place.lstrip('/'): target for place, target in tool.get('links', {}).items()})
    return places


def tool_root(name, run=subprocess.run, catalog=None):
    """Builds the platform's tools for its architecture: ({place: (bytes, mode)}, {place: link target})."""
    catalog = catalog or load()
    arch = catalog['platforms'][name]['arch']
    files, links = {}, {}
    for tool in tools(name, catalog).values():
        run([sys.executable, str(DROSS / tool['builder']), '--arch', arch], check=True, stdout=subprocess.DEVNULL)
        for built, place in tool['files'].items():
            data = (DROSS / tool['out'] / built.format(arch=arch)).read_bytes()
            files[place.lstrip('/')] = (data, 0o755 if data[:4] == b'\x7fELF' else 0o644)
        links.update({place.lstrip('/'): target for place, target in tool.get('links', {}).items()})
    return files, links


def add_tools(archive, name, built=None):
    """Adds the platform's tools to a root archive being written (`built`: tool_root's result, if already made)."""
    files, links = built or tool_root(name)
    for place, (data, mode) in sorted(files.items()):
        entry = tarfile.TarInfo(place)
        entry.size, entry.mode = len(data), mode
        archive.addfile(entry, io.BytesIO(data))
    for place, target in sorted(links.items()):
        entry = tarfile.TarInfo(place)
        entry.type, entry.linkname, entry.mode = tarfile.SYMTYPE, target, 0o777
        archive.addfile(entry)


def image_inputs(modules):
    """The build inputs an image was given, from what it carries: the browser, and the AGX owner (every hallow image),
    with which Quake is the native one on the GPU."""
    return {name for name, module in [('browser', 'oscar-browser-window'), ('agx', 'apple-agxd')] if module in modules}


def root_files(archive):
    """{path: bytes} of the files in a root archive, or {} without one."""
    if not archive:
        return {}
    with tarfile.open(fileobj=io.BytesIO(archive)) as root:
        return {m.name.removeprefix('./'): root.extractfile(m).read() for m in root if m.isfile()}


def launcher_lines(modules):
    conf = modules.get('init.conf', b'').decode(errors='replace')
    return [line for line in conf.splitlines()
            if line.split()[:2] in (['native', 'oscar-launcher'], ['start', 'oscar-launcher'], ['service', 'oscar-launcher'])]


def ship_problems(modules):
    """What an image lacks to take tools/ship.py on the running machine: a programs folder served to the launcher, the
    launcher as a service a shipped build replaces, SSH, and the root's /oscar and /etc/dross-platform."""
    conf = [line.split() for line in modules.get('init.conf', b'').decode(errors='replace').splitlines() if line.strip()]
    problems = []
    if not any(w[:2] in (['native', 'fsd'], ['service', 'fsd']) and any(x.startswith('%programs-root=') for x in w) for w in conf):
        problems.append('fsd serves no programs folder (%programs-root)')
    if not any(w[0] == 'broker' and any(x.startswith('%rules/desktop=') and 'programs:' in x for x in w) for w in conf):
        problems.append('the desktop view has no `programs` rule')
    if not any(w[:2] == ['service', 'oscar-launcher'] and any(x.startswith('%shipped=') for x in w) for w in conf):
        problems.append('the launcher is not a service with a %shipped build')
    # Dropbear, started by a line of its own or run as an init service.
    if not any(w[0] in ('start', 'service') and any('dropbear' in x for x in w[1:4]) for w in conf):
        problems.append('no SSH (dropbear) for ship.py')
    root = root_files(modules.get('rootfs.tar'))
    if 'etc/dross-platform' not in root:
        problems.append('the root has no /etc/dross-platform')
    if modules.get('rootfs.tar'):
        with tarfile.open(fileobj=io.BytesIO(modules['rootfs.tar'])) as archive:
            if not any(m.name.removeprefix('./') == 'oscar' for m in archive):
                problems.append('the root has no /oscar')
    return [f'ship.py: {problem}' for problem in problems]


# What an image without a resource service adds to the launcher's grants for the browser: its
# assets, their lengths and hashes, CPU rendering, and the apps and page it opens at start.
BROWSER_GRANT_VALUES = ('asset-bytes/', 'asset-sha256/', 'font-bytes/', 'font-sha256/', 'gpu-software', 'start',
                        'browser-url')


def rv_launcher_header(modules):
    """Instance routing and direct fonts for the standalone RV desktop without a resource service."""
    header = 'unix-instance-only\n'
    if 'oscar-six' in modules:
        for name in ('NotoSans-Regular.ttf', 'NotoSansMono-Regular.ttf'):
            if name in modules:
                header += f'grant {name} grant/oscar-six/file/{name}\n'
    return header.encode()


def browser_grants_extend(found, expected):
    """Whether `found` is the catalog's launcher grants, `expected`, and only the browser's lines after them."""
    if not found.startswith(expected):
        return False
    for line in found[len(expected):].decode(errors='replace').splitlines():
        words = line.split()
        if not (len(words) == 3 and (words[0] == 'grant' and words[1].startswith('browser-')
                                     or words[0] == 'value' and words[1].startswith(BROWSER_GRANT_VALUES))):
            return False
    return True


def check(name, modules):
    """Problems with an image's apps, given its modules: [] when it carries exactly the catalog's apps for `name`."""
    if 'oscar-launcher' not in modules and not any(n.startswith('oscar-launcher') for n in modules):
        if not any(line for line in launcher_lines(modules)):
            return [f'{name}: the image has no launcher']
    if 'launcher-programs.pack' in modules:
        # The launcher's programs come in its pack (desktop_graph.launcher_packs): check them as modules.
        import desktop_graph
        modules = {**desktop_graph.unpack(modules['launcher-programs.pack']), **modules}
    inputs = image_inputs(modules)
    shipped = platform(name, inputs)
    expected = apps_conf(name, inputs)
    problems = []
    found = modules.get('apps.conf')
    if found is None:
        problems.append('no apps.conf: the launcher would list its built-in programs, not the catalog\'s')
    elif found.rstrip(b'\0') != expected:
        lines = {line for line in found.rstrip(b'\0').decode(errors='replace').splitlines() if line and not line.startswith('#')}
        want = {line for line in expected.decode().splitlines() if line and not line.startswith('#')}
        for line in sorted(lines - want):
            problems.append(f'apps.conf lists what the catalog does not ship here: {line}')
        for line in sorted(want - lines):
            problems.append(f'apps.conf lacks: {line}')
        if not problems:
            problems.append('apps.conf differs from the catalog\'s')
    for line in launcher_lines(modules):
        if '=apps' not in line.split() and not any(word.endswith('=apps') for word in line.split()):
            problems.append('the launcher is not given apps.conf as `apps`')
    for program in sorted(shipped.programs - shipped.disk_programs):
        if program not in modules:
            problems.append(f'missing program {program}')
    root = None
    for grant in shipped.grants:
        if modules.get(grant.module) == grant.file.read_bytes():
            continue
        if root is None:
            root = root_files(modules.get('rootfs.tar'))
        if root.get(f'usr/share/dross/apps/{grant.module}') != grant.file.read_bytes():
            problems.append(f'missing {grant.program}\'s grant {grant.name} ({grant.module})')
    if not load()['platforms'][name].get('ship-exception'):
        problems += ship_problems(modules)
    # A root on the data disk (`disk` names LINUX_ROOT) has the tools there, not in the image's.
    places = {} if shipped.linux_on_disk else tool_places(name)
    if places and modules.get('rootfs.tar'):
        with tarfile.open(fileobj=io.BytesIO(modules['rootfs.tar'])) as archive:
            members = {m.name.removeprefix('./'): m for m in archive}
        for place, target in sorted(places.items()):
            member = members.get(place)
            if member is None or (target is None and not member.isfile()) or (target and member.linkname != target):
                problems.append(f'the root lacks the tool /{place}' + (f' (a link to {target})' if target else ''))
    if 'launcher-grants' in modules:
        found = modules['launcher-grants'].rstrip(b'\0')
        expected = shipped.launcher_conf()
        if name == 'five' and found.startswith(b'unix-instance-only\n'):
            expected = rv_launcher_header(modules) + expected
        if not browser_grants_extend(found, expected):
            problems.append("launcher-grants differs from the catalog's")
    # Programs of apps the catalog leaves out here mustn't ride along.
    catalog_programs = {spec['program'] for spec in load()['apps'].values()}
    for program in sorted(catalog_programs - shipped.programs):
        if program in modules:
            problems.append(f'carries {program}, which the catalog leaves out of {name}')
    return problems


def check_log(name, text, inputs=()):
    """Problems with what a booted launcher listed (its `launcher: lists ...` line in a serial log), against the catalog."""
    import re
    lists = re.findall(r'launcher: lists ([^\r\n]*)', text)
    if not lists:
        return ['the log has no `launcher: lists` line']
    want = [row[0] for row in entries(apps_conf(name, inputs))]
    have = lists[-1].split()
    if have != want:
        return [f'the launcher listed {" ".join(have)}; the catalog has {" ".join(want)}']
    return []


def table():
    """The inventory: each app on each platform."""
    loaded = load()
    names = list(loaded['platforms'])
    shipped = {n: platform(n, catalog=loaded) for n in names}
    rows = ['| App | ' + ' | '.join(names) + ' |', '| --- |' + ' --- |' * len(names)]
    for app, spec in loaded['apps'].items():
        cells = []
        for n in names:
            entry = next((e for e in shipped[n].entries if e.id == app), None)
            if entry is None:
                exception = loaded['platforms'][n]['exceptions'][app]
                cells.append(f"with `--{exception['unless']}`" if exception.get('unless') else 'no')
            else:
                cells.append(f'{entry.runs}')
        rows.append(f"| {spec['name']} (`{spec['program']}`) | " + ' | '.join(cells) + ' |')
    return '\n'.join(rows) + '\n'


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(dest='command', required=True)
    conf = commands.add_parser('apps-conf')
    conf.add_argument('platform')
    conf.add_argument('--with', dest='inputs', action='append', default=[])
    checking = commands.add_parser('check')
    checking.add_argument('platform')
    checking.add_argument('directory', type=Path)
    logged = commands.add_parser('check-log')
    logged.add_argument('platform')
    logged.add_argument('log', type=Path)
    logged.add_argument('--with', dest='inputs', action='append', default=[])
    commands.add_parser('table')
    args = parser.parse_args()
    if args.command == 'apps-conf':
        sys.stdout.write(apps_conf(args.platform, args.inputs).decode())
    elif args.command == 'table':
        sys.stdout.write(table())
    elif args.command == 'check-log':
        problems = check_log(args.platform, args.log.read_text(errors='replace'), args.inputs)
        for problem in problems:
            print(f'app catalog: {args.platform}: {problem}', file=sys.stderr)
        if problems:
            sys.exit(1)
        print(f'app catalog: {args.platform}: the launcher listed the catalog\'s apps')
    else:
        problems = check(args.platform, image_entries(args.directory))
        for problem in problems:
            print(f'app catalog: {args.platform}: {problem}', file=sys.stderr)
        if problems:
            sys.exit(1)
        print(f'app catalog: {args.platform}: the image carries the catalog\'s apps')


if __name__ == '__main__':
    main()
