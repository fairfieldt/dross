"""Private, patch-recorded native source trees. Never modify the host baseline or Cargo registry."""
from contextlib import contextmanager
import fcntl
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import re
import shutil
import stat
import subprocess
import sys
import tarfile
import tomllib
from urllib.request import urlopen

from native_git import archive_from_git

from prepare import HERE, OUT, PIN, authenticate_archive, extract_archive, sha256

_sdk_spec = importlib.util.spec_from_file_location(
    'native_source_sdk', HERE.parents[2] / 'dross/toolchain/prepare.py')
_sdk = importlib.util.module_from_spec(_sdk_spec)
_sdk_spec.loader.exec_module(_sdk)

_dependencies_spec = importlib.util.spec_from_file_location(
    'native_source_dependencies', _sdk.HERE / 'native_dependencies.py')
_dependencies = importlib.util.module_from_spec(_dependencies_spec)
_dependencies_spec.loader.exec_module(_dependencies)


def fetch_dependencies(manifest, lock, target, env, evidence, timeout):
    return _dependencies.prepare(manifest, lock, target, env, evidence, timeout,
        metadata_packages=('mozjs_collator_glue', 'mozjs_locale_glue',
                           'mozjs_normalizer_glue', 'mozjs_properties_glue'),
        archive_root=OUT / 'native-downloads')


validate_dependency_fetch = _dependencies.validate_dependency_fetch

NATIVE_CRATES = ['mozjs_sys', 'mozjs_icu_collator', 'mozjs_icu_normalizer', 'libc', 'surfman', 'freetype-sys', 'ipc-channel', 'mio',
                 'getrandom', 'socket2', 'hyper-util', 'tokio', 'rustls-platform-verifier', 'aws-lc-sys', 'wr_glyph_rasterizer', 'webrender', 'webdriver', 'imsz', 'gaol', 'libsqlite3-sys', 'url', 'inventory']
NATIVE_GIT_COMPONENTS = ['stylo']
GIT_GROUPS = {
    'stylo': {
        'url': 'https://github.com/servo/stylo',
        'packages': {
            'stylo': 'style', 'selectors': 'selectors', 'servo_arc': 'servo_arc',
            'stylo_atoms': 'stylo_atoms', 'stylo_derive': 'style_derive',
            'stylo_dom': 'stylo_dom', 'stylo_malloc_size_of': 'malloc_size_of',
            'stylo_static_prefs': 'stylo_static_prefs', 'stylo_traits': 'style_traits',
            'to_shmem': 'to_shmem', 'to_shmem_derive': 'to_shmem_derive',
        },
    },
}
COMPONENTS = [*NATIVE_CRATES, *NATIVE_GIT_COMPONENTS, 'servo']
AVAILABLE_COMPONENTS = [*dict.fromkeys([*NATIVE_CRATES, 'mio', 'socket2', 'hyper-util', 'tokio',
                                      'aws-lc-sys', 'libsqlite3-sys', 'rustls-platform-verifier', 'wr_glyph_rasterizer', *GIT_GROUPS, 'getrandom', 'servo'])]
VERSION_SELECTIONS = {'getrandom': '0.4.1'}
PATCHES = HERE / 'engine/patches'
NATIVE_LOCK = HERE / 'engine/native.Cargo.lock'
COMPATIBILITY_PINS = HERE / 'engine/native-compatibility.json'
ADAPTERS = {
    'servo': ('engine/m2', 'ports/oscar'),
    'surfman': ('engine/surfman', 'src'),
    'libc': ('engine/libc', 'src'),
    'ipc-channel': ('engine/ipc', 'src/platform/dross'),
    'mio': ('engine/network/mio', 'src/sys/dross'),
    'socket2': ('engine/network/socket2', 'src/sys/dross'),
    'getrandom': ('engine/getrandom', 'src/backends'),
    'gaol': ('engine/gaol', 'platform/dross'),
}
SERVO_OVERLAYS = {
    'engine/native/context.rs': 'ports/oscar/context.rs',
    'engine/fonts/native.rs': 'components/shared/fonts/native.rs',
    'engine/fonts/native_catalog.rs': 'components/shared/fonts/native_catalog.rs',
    'engine/fonts/font_list.rs': 'components/fonts/platform/freetype/dross/font_list.rs',
}


def host_libclang(env):
    """Use the host LLVM/Xcode toolchain's library, never a target sysroot."""
    explicit = env.get('LIBCLANG_PATH')
    candidates = [Path(explicit).expanduser()] if explicit else []
    if not explicit:
        llvm = env.get('LLVM_CONFIG_PATH') or shutil.which('llvm-config')
        if llvm:
            candidates.append(Path(subprocess.check_output([llvm, '--libdir'], text=True).strip()))
        clang = shutil.which('clang')
        if clang:
            candidates.append(Path(clang).resolve().parents[1] / 'lib')
        if sys.platform == 'darwin' and shutil.which('xcrun'):
            clang = Path(subprocess.check_output(['xcrun', '--find', 'clang'], text=True).strip())
            candidates.append(clang.resolve().parents[1] / 'lib')
    # Distributions version the C library before or after its extension;
    # libclang-cpp and compiler runtimes expose different interfaces.
    library_name = r'libclang(?:-[0-9]+(?:\.[0-9]+)*)?(?:\.so(?:\.[0-9]+)*|(?:\.[0-9]+)*\.dylib|\.dll)'
    for candidate in candidates:
        files = [candidate] if candidate.is_file() else sorted(candidate.glob('libclang*'))
        for library in files:
            if library.is_file() and re.fullmatch(library_name, library.name):
                return {'path': str(library.resolve()), 'sha256': sha256(library),
                        'directory': str(library.resolve().parent)}
    raise ValueError('host libclang not found; install LLVM or select its library with LIBCLANG_PATH')


def host_elf_tools(env, libclang):
    """Select real host ELF tools for cross configure, retaining their identity."""
    readelf = env.get('READELF')
    if not readelf:
        readelf = shutil.which('llvm-readelf') or shutil.which('readelf')
    if not readelf:
        directories = [Path(libclang['directory']).parent / 'bin']
        llvm = env.get('LLVM_CONFIG_PATH') or shutil.which('llvm-config')
        if llvm:
            directories.append(Path(subprocess.check_output([llvm, '--bindir'], text=True).strip()))
        brew = shutil.which('brew')
        if brew:
            prefix = subprocess.run([brew, '--prefix', 'llvm'], text=True,
                                    stdout=subprocess.PIPE, stderr=subprocess.PIPE)
            if prefix.returncode == 0:
                directories.append(Path(prefix.stdout.strip()) / 'bin')
        readelf = next((str(path / 'llvm-readelf') for path in directories
                        if (path / 'llvm-readelf').is_file()), None)
    objcopy = env.get('OBJCOPY')
    if not objcopy:
        path = _sdk.HERE / 'mesa/gpu_namespace.py'
        spec = importlib.util.spec_from_file_location('native_host_elf', path)
        namespace = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(namespace)
        objcopy = str(namespace.objcopy_tool())
    result = {}
    for key, selected in [('READELF', readelf), ('OBJCOPY', objcopy)]:
        tool = Path(selected) if selected else None
        if tool is not None and not tool.is_absolute():
            found = shutil.which(selected)
            tool = Path(found) if found else None
        if tool is None or not tool.is_file() or not os.access(tool, os.X_OK):
            raise ValueError(f'host {key} not found; install LLVM or select the executable with {key}')
        result[key] = {'path': str(tool), 'resolved_path': str(tool.resolve()),
                       'sha256': sha256(tool),
                       'version': subprocess.check_output([str(tool), '--version'], text=True)}
    return result


def pinned_servo_lock():
    path = HERE / 'engine/Cargo.lock'
    expected = json.loads((HERE / 'upstream-files.json').read_text())['Cargo.lock']
    if sha256(path) != expected:
        raise ValueError('engine/Cargo.lock must remain the complete pinned upstream lockfile')
    return tomllib.loads(path.read_text())


def git_inputs(name):
    group = GIT_GROUPS[name]
    packages = pinned_servo_lock()['package']
    root = next(p for p in packages if p['name'] == name)
    source = root['source']
    revision = source.rsplit('#', 1)[-1]
    if (len(revision) != 40 or any(c not in '0123456789abcdef' for c in revision)
            or source != f'git+{group["url"]}?rev={revision}#{revision}'):
        raise ValueError(f'{name}: expected a complete pinned Git revision')
    siblings = {p['name']: p['version'] for p in packages if p.get('source') == source}
    if siblings.keys() != group['packages'].keys():
        raise ValueError(f'{name}: pinned Git package group changed')
    directory = f'{name}-{revision}'
    return {'git_name': name, 'git_url': group['url'], 'git_revision': revision,
            'git_source': source, 'archive_url': f'git+{group["url"]}#{revision}',
            'directory': directory, 'destination': OUT / 'native-sources' / directory,
            'packages': {pkg: {'version': version, 'directory': group['packages'][pkg]}
                         for pkg, version in sorted(siblings.items())}}


def replacement_identities():
    identities = {(name, source_inputs(name)['package']['version']) for name in NATIVE_CRATES}
    for group in NATIVE_GIT_COMPONENTS:
        identities.update((name, p['version']) for name, p in git_inputs(group)['packages'].items())
    return identities


def validate_lock(path):
    """Permit native path packages, while retaining every external package pin."""
    servo_lock = pinned_servo_lock()
    sdk = HERE.parents[2] / 'dross/toolchain'
    allowed = set()
    # Native Oscar controls also use the desktop's exact locked packages. A
    # shared name can legitimately have a different pinned version; never
    # Additional ICU compatibility identities have their own explicit pins;
    # they do not change the immutable upstream Servo lock.
    for baseline in [HERE / 'engine/Cargo.lock', sdk / 'c-runtime/Cargo.lock',
                     HERE.parent / 'Cargo.lock']:
        lock = servo_lock if baseline == HERE / 'engine/Cargo.lock' else tomllib.loads(baseline.read_text())
        for package in lock['package']:
            if 'source' in package:
                allowed.add(tuple(package.get(k) for k in ['name', 'version', 'source', 'checksum']))
    compatibility = json.loads(COMPATIBILITY_PINS.read_text())
    if (compatibility.get('format') != 'dross-native-compatibility-pins-v1' or
        compatibility.get('upstream_lock_sha256') != sha256(HERE / 'engine/Cargo.lock')):
        raise ValueError('native compatibility pins do not match the upstream Servo lock')
    for package in compatibility['registry']:
        allowed.add(tuple(package[k] for k in ['name', 'version', 'source', 'checksum']))
    replacements = replacement_identities()
    replacement_names = {name for name, _ in replacements}
    packages = tomllib.loads(path.read_text())['package']
    for package in packages:
        if ('source' not in package and package['name'] in replacement_names
                and (package['name'], package['version']) not in replacements):
            raise ValueError(f'native path package changed its original version: {package}')
        if 'source' in package:
            identity = tuple(package.get(k) for k in ['name', 'version', 'source', 'checksum'])
            if identity not in allowed:
                raise ValueError(f'unpinned native dependency: {identity}')
    return {'sha256': sha256(path), 'packages': len(packages),
            'compatibility_pins_sha256': sha256(COMPATIBILITY_PINS),
            'registry_packages': sum('source' in p for p in packages)}


@contextmanager
def source_locks(components):
    """Build callers hold these locks through compilation as well as preparation."""
    directory = OUT / 'native-locks'
    directory.mkdir(parents=True, exist_ok=True)
    streams = []
    try:
        for name in sorted(set(components)):
            stream = (directory / name).open('a')
            fcntl.flock(stream, fcntl.LOCK_EX)
            streams.append(stream)
        yield
    finally:
        for stream in reversed(streams):
            stream.close()


def source_inputs(name):
    if name in GIT_GROUPS:
        return git_inputs(name)
    if name == 'servo':
        return {'archive_url': PIN['archive_url'], 'archive_sha256': PIN['archive_sha256'],
                'directory': f'servo-{PIN["revision"]}', 'destination': OUT / 'native-servo'}
    lock = pinned_servo_lock()
    candidates = [package for package in lock['package'] if package['name'] == name]
    if name in VERSION_SELECTIONS:
        candidates = [package for package in candidates if package['version'] == VERSION_SELECTIONS[name]]
    if len(candidates) != 1:
        raise ValueError(f'Expected one locked {name} package')
    package = candidates[0]
    directory = f'{name}-{package["version"]}'
    return {'archive_url': f'https://static.crates.io/crates/{name}/{directory}.crate',
            'archive_sha256': package['checksum'], 'directory': directory,
            'package': {'name': name, 'version': package['version']},
            'destination': OUT / 'native-sources' / directory}


def tree_files(source):
    files = {}
    for directory, children, names in os.walk(source):
        if Path(directory) == source:
            children[:] = [name for name in children if name != 'target']
        children[:] = [name for name in children if name != '__pycache__']
        for name in [*children, *names]:
            path = Path(directory) / name
            relative = path.relative_to(source).as_posix()
            if path.is_symlink():
                files[relative] = {'symlink': str(path.readlink())}
            elif path.is_file():
                files[relative] = {'sha256': sha256(path)}
    return files


def file_modes(source, files):
    return {path: stat.S_IMODE((source / path).stat().st_mode)
            for path, identity in files.items() if 'sha256' in identity}


def fetch(name, inputs):
    if name != 'servo':
        return _dependencies.registry_archive(
            {'name': name, 'version': inputs['directory'][len(name) + 1:],
             'checksum': inputs['archive_sha256']}, archive_root=OUT / 'native-downloads')
    archive = OUT / 'native-downloads' / (inputs['directory'] + '.tar.gz')
    archive.parent.mkdir(parents=True, exist_ok=True)
    if not archive.exists():
        cached = OUT / 'servo.tar.gz'
        if cached.exists():
            shutil.copy2(cached, archive)
        else:
            partial = archive.with_suffix('.download')
            with urlopen(inputs['archive_url'], timeout=60) as response, partial.open('wb') as output:
                shutil.copyfileobj(response, output)
            partial.replace(archive)
    return archive


def prepare_components(components, evidence):
    """Caller must hold source_locks; evidence is a fresh retained directory."""
    evidence.mkdir(parents=True, exist_ok=False)
    state_dir = OUT / 'native-state'
    state_dir.mkdir(parents=True, exist_ok=True)
    records = {}
    for name in components:
        inputs = source_inputs(name)
        git_identity = None
        if name in GIT_GROUPS:
            git_archive, git_identity = archive_from_git(inputs, OUT, evidence)
        archive_hash = git_identity['archive_sha256'] if git_identity else inputs['archive_sha256']
        archive_verification = None
        if name == 'servo':
            archive = fetch(name, inputs)
            archive_verification = authenticate_archive(archive)
        source = inputs['destination']
        patches = sorted((PATCHES / name).glob('*.patch'))
        patch_ids = {str(p.relative_to(HERE)): sha256(p) for p in patches}
        adapter_root, adapter_destination = ADAPTERS.get(name, (None, None))
        adapter = HERE / adapter_root if adapter_root else None
        adapter_ids = tree_files(adapter) if adapter and adapter.exists() else {}
        identity = {'preparation_version': 3,
                    'archive_url': inputs['archive_url'],
                    'patches': patch_ids, 'adapter': adapter_ids,
                    'adapter_modes': file_modes(adapter, adapter_ids) if adapter else {}}
        if git_identity:
            identity['git'] = git_identity
            identity['packages'] = inputs['packages']
        if name == 'servo':
            identity['reference_archive_sha256'] = archive_hash
            identity['archive_tree_sha256'] = archive_verification['tree_sha256']
            identity['native_crates'] = {crate: source_inputs(crate)['directory'] for crate in NATIVE_CRATES}
            identity['native_git'] = {group: git_inputs(group) for group in NATIVE_GIT_COMPONENTS}
            for group in identity['native_git'].values():
                group['destination'] = str(group['destination'])
            identity['native_lock'] = sha256(NATIVE_LOCK) if NATIVE_LOCK.exists() else None
            identity['overlays'] = {path: sha256(HERE / path)
                                    for path in SERVO_OVERLAYS if (HERE / path).exists()}
        else:
            identity['archive_sha256'] = archive_hash
        state_path = state_dir / f'{name}.json'
        state = json.loads(state_path.read_text()) if state_path.exists() else None
        reused = state is not None and state['identity'] == identity and source.exists()
        if state is not None and source.exists():
            actual = tree_files(source)
            if (actual != state['files'] or
                    ('modes' in state and file_modes(source, actual) != state['modes'])):
                raise ValueError(f'{source}: private native source changed outside recorded patches')
        if not reused:
            archive = archive if name == 'servo' else git_archive if git_identity else fetch(name, inputs)
            temporary = OUT / f'.native-unpack-{name}'
            if temporary.exists():
                shutil.rmtree(temporary)
            temporary.mkdir()
            if name == 'servo':
                extract_archive(archive, temporary, archive_verification)
            else:
                with tarfile.open(archive) as packed:
                    packed.extractall(temporary, filter='data')
            prepared = temporary / inputs['directory']
            with (evidence / f'{name}-patches.log').open('w') as log:
                for patch in patches:
                    command = ['patch', '--batch', '--fuzz=0', '--no-backup-if-mismatch', '-p1', '-i', str(patch)]
                    log.write(json.dumps(command) + '\n')
                    log.flush()
                    subprocess.run(command, cwd=prepared, stdout=log, stderr=subprocess.STDOUT, check=True)
            if adapter_ids:
                shutil.copytree(adapter, prepared / adapter_destination, dirs_exist_ok=True)
            if name == 'servo':
                for path in identity['overlays']:
                    destination = prepared / SERVO_OVERLAYS[path]
                    destination.parent.mkdir(parents=True, exist_ok=True)
                    shutil.copy2(HERE / path, destination)
                manifest = prepared / 'Cargo.toml'
                text = manifest.read_text()
                marker = '[patch.crates-io]\n'
                if marker not in text:
                    raise ValueError('Native Servo workspace patch section moved')
                text = text.replace(marker, marker + ''.join(
                    f'{crate} = {{ path = "../native-sources/{directory}" }}\n'
                    for crate, directory in identity['native_crates'].items()), 1)
                for group in identity['native_git'].values():
                    text += '\n[patch."' + group['git_url'] + '"]\n'
                    for pkg, package in group['packages'].items():
                        text += f'{pkg} = {{ path = "../native-sources/{group["directory"]}/{package["directory"]}" }}\n'
                manifest.write_text(text)
                if NATIVE_LOCK.exists():
                    validate_lock(NATIVE_LOCK)
                    shutil.copy2(NATIVE_LOCK, prepared / 'Cargo.lock')
            elif git_identity:
                workspace = tomllib.loads((prepared / 'Cargo.toml').read_text()).get('workspace', {}).get('package', {})
                for pkg, expected in inputs['packages'].items():
                    actual = tomllib.loads((prepared / expected['directory'] / 'Cargo.toml').read_text())['package']
                    version = actual['version']
                    if isinstance(version, dict) and version.get('workspace'):
                        version = workspace['version']
                    if actual['name'] != pkg or version != expected['version']:
                        raise ValueError(f'{name}: patched Git package identity changed: {pkg}')
            else:
                package = tomllib.loads((prepared / 'Cargo.toml').read_text())['package']
                if {key: package[key] for key in ['name', 'version']} != inputs['package']:
                    raise ValueError(f'{name}: native patches must preserve the locked package name/version')
            source.parent.mkdir(parents=True, exist_ok=True)
            _sdk.publish_tree(prepared, source, keep=lambda path:
                              path.parts[0] == 'target' or '__pycache__' in path.parts)
            files = tree_files(source)
            modes = file_modes(source, files)
            expected = tree_files(prepared)
            if files != expected or modes != file_modes(prepared, expected):
                raise ValueError(f'{source}: published native source differs from its preparation')
            shutil.rmtree(temporary)
            # Keep the files/hash schema stable: configure fingerprints consume
            # it. Mode validation is separate and cannot invalidate C++ source.
            state = {'identity': identity, 'files': files, 'modes': modes}
            state_path.write_text(json.dumps(state, sort_keys=True) + '\n')
        record = {'source': str(source), 'identity': identity, 'reused': reused,
                  'files_checked': len(state['files']), 'state_sha256': sha256(state_path)}
        if archive_verification:
            record['archive_verification'] = archive_verification
        (evidence / f'{name}.json').write_text(json.dumps(record, indent=2) + '\n')
        records[name] = record
        print(f'{name}: {source} ({record["files_checked"]} source files)', flush=True)
    return records
