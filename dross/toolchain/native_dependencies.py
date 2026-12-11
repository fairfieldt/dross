"""Prepare pinned Cargo graphs with ordinary offline and directory-source semantics."""
from concurrent.futures import ThreadPoolExecutor
import fcntl
import hashlib
import json
import os
from pathlib import Path, PurePosixPath
import re
import shutil
import signal
import subprocess
import sys
import tarfile
import tempfile
import time
import tomllib
from urllib.request import urlopen

REGISTRY = Path(__file__).resolve().parents[2] / 'target/native-registry'


def sha256(path):
    with Path(path).open('rb') as stream:
        return hashlib.file_digest(stream, 'sha256').hexdigest()


def _offline_cache_miss(text):
    if 'offline mode' not in text and '--offline' not in text:
        return False
    return (('no matching package named `' in text and 'location searched:' in text)
            or 'attempting to make an HTTP request, but --offline was specified' in text
            or ("can't checkout from" in text and 'you are in the offline mode' in text)
            or ('failed to lookup reference in preexisting repository' in text)
            or ('failed to select a version for the requirement' in text and '(locked to ' in text
                and "candidate versions found which didn't match" in text))


def _host_triple(env):
    for line in subprocess.check_output(['rustc', '-vV'], env=env, text=True).splitlines():
        if line.startswith('host: '):
            return line[len('host: '):].strip()
    raise RuntimeError('rustc -vV names no host')


def _fetch_locked(manifest, lock, target, env, evidence, timeout, *, build_std=True):
    before = lock.read_bytes()
    base_command = ['cargo', 'fetch', '--locked', '--manifest-path', str(manifest)]
    standard_lock = None
    if target is not None:
        # The offline build that follows also wants every package whose dependency is
        # active on the build host, compiled or not (surfman's wayland-sys on Linux, say).
        # Fetching for the target alone passes only while an older fetch left them cached.
        base_command += ['--target', str(target), '--target', _host_triple(env)]
        if build_std:
            base_command += ['-Zjson-target-spec', '-Zbuild-std=std,panic_abort',
                             '-Zbuild-std-features=compiler-builtins-mem']
        if build_std and env.get('__CARGO_TESTS_ONLY_SRC_ROOT'):
            standard_lock = Path(env['__CARGO_TESTS_ONLY_SRC_ROOT']) / 'Cargo.lock'
            standard_before = standard_lock.read_bytes()
    record = {'passed': False, 'processes_reaped': False, 'command': base_command, 'lock_path': str(lock), 'attempts': [],
              'cargo_home': env.get('CARGO_HOME', str(Path.home() / '.cargo')),
              'offline': env.get('CARGO_NET_OFFLINE', 'false'),
              'lock_sha256_before': hashlib.sha256(before).hexdigest()}
    log_path = evidence / 'fetch.log'
    log_path.write_bytes(b'')
    started = time.monotonic()
    try:
        for offline in (True, False):
            command = [*base_command, *(['--offline'] if offline else [])]
            attempt = {'command': command, 'offline': offline, 'passed': False, 'reaped': False}
            record['attempts'].append(attempt)
            record['command'] = command
            (evidence / 'fetch.json').write_text(json.dumps(record, indent=2) + '\n')
            attempt_started = time.monotonic()
            offset = log_path.stat().st_size
            try:
                with log_path.open('ab') as log:
                    process = subprocess.Popen(command, cwd=manifest.parent, env=env, stdout=log,
                                               stderr=subprocess.STDOUT, start_new_session=True)
                    try:
                        attempt['returncode'] = process.wait(timeout=max(0.001, timeout - (time.monotonic() - started)))
                        attempt['reaped'] = True
                    except BaseException as error:
                        try:
                            os.killpg(process.pid, signal.SIGKILL)
                        except ProcessLookupError:
                            pass
                        process.wait()
                        attempt.update(reaped=True, returncode='timeout' if isinstance(error, subprocess.TimeoutExpired) else 'interrupted')
                        if not isinstance(error, subprocess.TimeoutExpired):
                            raise
            finally:
                attempt['seconds'] = time.monotonic() - attempt_started
                output = log_path.read_bytes()[offset:]
                attempt['log'] = {'path': str(log_path), 'offset': offset, 'bytes': len(output),
                                  'sha256': hashlib.sha256(output).hexdigest()}
                after = lock.read_bytes()
                record.update(returncode=attempt.get('returncode'), lock_sha256_after=hashlib.sha256(after).hexdigest(),
                              lock_unchanged=before == after)
                attempt['lock_unchanged'] = before == after
                if standard_lock is not None:
                    standard_after = standard_lock.read_bytes()
                    record['standard_library_lock'] = {
                        'path': str(standard_lock), 'sha256_before': hashlib.sha256(standard_before).hexdigest(),
                        'sha256_after': hashlib.sha256(standard_after).hexdigest(), 'unchanged': standard_before == standard_after}
                    attempt['standard_library_lock_unchanged'] = standard_before == standard_after
                    if standard_before != standard_after:
                        raise ValueError('locked dependency fetch changed the Rust library Cargo.lock')
                if before != after:
                    raise ValueError('locked dependency fetch changed Cargo.lock')
            if attempt['returncode'] == 0:
                attempt['passed'] = record['passed'] = True
                record['fetch_mode'] = 'offline' if offline else 'online'
                return record
            attempt['cache_miss'] = offline and _offline_cache_miss(output.decode(errors='replace'))
            restricted = str(record['offline']).lower() not in ('', 'false')
            if (not attempt['cache_miss'] or restricted or attempt['returncode'] == 'timeout'
                    or time.monotonic() - started >= timeout):
                break
        raise RuntimeError(f'locked dependency fetch failed: {record["returncode"]}')
    except BaseException as error:
        record['error'] = str(error)
        raise
    finally:
        record['processes_reaped'] = bool(record['attempts']) and all(item.get('reaped') is True for item in record['attempts'])
        record['seconds'] = time.monotonic() - started
        (evidence / 'fetch.json').write_text(json.dumps(record, indent=2) + '\n')


def _fetch_dependency_graphs(manifest, lock, target, env, evidence, timeout, vendor=None, *,
                             metadata_packages=(), archive_root=None, build_std=True):
    """Prepare native/build-std and cbindgen's immutable published metadata."""
    record = _fetch_locked(manifest, lock, target, env, evidence, timeout, build_std=build_std)
    record['passed'] = False
    record['binding_metadata'] = {}
    try:
        cache = Path(record['cargo_home']) / 'registry'
        # cbindgen runs Cargo metadata from these published crates, outside the
        # application's [patch] workspace. Their own published locks are inputs
        # to header generation, never replacements for the application's graph.
        for package in tomllib.loads(lock.read_text())['package']:
            if (package['name'] not in metadata_packages
                    or package.get('source') != 'registry+https://github.com/rust-lang/crates.io-index'):
                continue
            name = f'{package["name"]}-{package["version"]}'
            archives = ([Path(vendor['archive_root']) / (name + '.crate')] if vendor else
                        [path for path in cache.glob(f'cache/*/{name}.crate') if sha256(path) == package['checksum']])
            if len(archives) != 1 or sha256(archives[0]) != package['checksum']:
                raise ValueError(f'{name}: expected one checksum-pinned binding-generator archive')
            archive = archives[0]
            source = Path(vendor['directory']) / name if vendor else cache / 'src' / archive.parent.name / name
            with tarfile.open(archive) as original:
                for filename in ['Cargo.toml', 'Cargo.lock']:
                    data = original.extractfile(f'{name}/{filename}').read()
                    if (source / filename).read_bytes() != data:
                        raise ValueError(f'{name}: binding-generator {filename} differs from its published archive')
            retained = evidence / 'binding-metadata' / name
            retained.mkdir(parents=True)
            record['active_graph'] = str(retained / 'fetch.json')
            metadata = _fetch_locked(source / 'Cargo.toml', source / 'Cargo.lock', None,
                                     env, retained, timeout)
            record['binding_metadata'][name] = {
                'archive': str(archive), 'archive_sha256': package['checksum'],
                'record': str(retained / 'fetch.json'), **metadata,
            }
        record['passed'] = True
        return record
    except Exception as error:
        record['error'] = str(error)
        raise
    finally:
        proofs = [bool(record['attempts']) and all(item.get('reaped') is True for item in record['attempts'])]
        proofs.extend(item.get('processes_reaped') is True for item in record['binding_metadata'].values())
        if record.get('active_graph'):
            active = Path(record['active_graph'])
            proofs.append(active.exists() and json.loads(active.read_text()).get('processes_reaped') is True)
        record['processes_reaped'] = all(proofs)
        (evidence / 'fetch.json').write_text(json.dumps(record, indent=2) + '\n')


def _cargo_setting(name, manifest, env):
    command = ['cargo', '-Zunstable-options', 'config', 'get', '--format', 'json', name]
    result = subprocess.run(command, cwd=manifest.parent, env=env, capture_output=True, text=True, timeout=15)
    if result.returncode:
        if f'config value `{name}` is not set' in result.stderr:
            return None
        raise ValueError('cannot inspect effective Cargo configuration: ' + name)
    value = json.loads(result.stdout)
    for key in name.split('.'):
        value = value[key]
    return value


def _directory_source_allowed(manifest, env):
    if str(env.get('CARGO_NET_OFFLINE', '')).lower() not in ('', 'false'):
        return False
    if _cargo_setting('net.offline', manifest, env) is True:
        return False
    # Never replace an explicitly selected mirror or source/credential policy.
    if _cargo_setting('source', manifest, env):
        return False
    if _cargo_setting('registries.crates-io', manifest, env):
        return False
    return not any(key in env for key in ('CARGO_REGISTRIES_CRATES_IO_INDEX', 'CARGO_REGISTRIES_CRATES_IO_PROTOCOL'))


def _registry_packages(documents):
    packages, occurrences = {}, 0
    for document in documents:
        for package in document['package']:
            if package.get('source') != 'registry+https://github.com/rust-lang/crates.io-index':
                continue
            name, version, checksum = (package[key] for key in ('name', 'version', 'checksum'))
            if (not re.fullmatch(r'[A-Za-z0-9][A-Za-z0-9_-]*', name)
                    or not re.fullmatch(r'[A-Za-z0-9][A-Za-z0-9.+-]*', version)
                    or not re.fullmatch('[0-9a-f]{64}', checksum)):
                raise ValueError('invalid locked registry package identity')
            key = (name, version)
            if key in packages and packages[key]['checksum'] != checksum:
                raise ValueError('conflicting locked registry checksums')
            packages[key] = package
            occurrences += 1
    return packages, occurrences - len(packages)


def registry_archive(package, *, archive_root=None, cargo_home=None, timeout=60, deadline=None):
    _registry_packages([{'package': [{**package, 'source': 'registry+https://github.com/rust-lang/crates.io-index'}]}])
    name = package['name'] + '-' + package['version']
    directory = Path(archive_root) if archive_root else REGISTRY / 'archives'
    directory.mkdir(parents=True, exist_ok=True)
    archive = directory / (name + '.crate')
    if not archive.exists():
        home = Path(cargo_home or os.environ.get('CARGO_HOME', Path.home() / '.cargo'))
        cached = next((p for p in (home / 'registry/cache').glob(f'*/{name}.crate')
                       if sha256(p) == package['checksum']), None)
        if cached:
            shutil.copy2(cached, archive)
        else:
            partial = archive.with_suffix('.download')
            url = f'https://static.crates.io/crates/{package["name"]}/{name}.crate'
            with urlopen(url, timeout=timeout) as response, partial.open('wb') as output:
                if not response.geturl().startswith('https://'):
                    raise ValueError('registry source transport left HTTPS')
                size = 0
                while block := response.read(1 << 20):
                    size += len(block)
                    if size > 1 << 30 or (deadline is not None and time.monotonic() >= deadline):
                        raise TimeoutError('registry source download exceeded its bounds')
                    output.write(block)
            partial.replace(archive)
    if sha256(archive) != package['checksum']:
        raise ValueError('canonical registry archive checksum differs: ' + name)
    return archive


def _vendor_package(package, directory, cargo_home, deadline, archive_root=None):
    if time.monotonic() >= deadline:
        raise TimeoutError('locked directory-source preparation timed out')
    name = package['name'] + '-' + package['version']
    archive = registry_archive(package, cargo_home=cargo_home, archive_root=archive_root,
                               timeout=min(60, deadline - time.monotonic()), deadline=deadline)
    destination = directory / name
    if destination.is_symlink():
        raise ValueError('directory source package must not be a symlink')
    reused = destination.exists()
    if reused and any(path.is_symlink() for path in destination.rglob('*')):
        raise ValueError('directory source must not contain symlinks')
    with tempfile.TemporaryDirectory(prefix='.crate-', dir=directory.parent) as temporary:
        output = destination if reused else Path(temporary) / name
        files, seen, total = {}, set(), 0
        with tarfile.open(archive) as packed:
            for member in packed:
                path = PurePosixPath(member.name)
                if (path.is_absolute() or '..' in path.parts or str(path) != member.name
                        or not path.parts or path.parts[0] != name or member.name in seen):
                    raise ValueError('unsafe or duplicate crate archive path: ' + name)
                seen.add(member.name)
                if len(seen) > 200_000:
                    raise ValueError('crate archive exceeds extraction bounds: ' + name)
                if member.isdir():
                    continue
                if not member.isfile() or len(path.parts) < 2 or path.name == '.cargo-checksum.json':
                    raise ValueError('unsupported crate archive member: ' + name)
                total += member.size
                if member.size < 0 or total > 1 << 30 or len(seen) > 200_000:
                    raise ValueError('crate archive exceeds extraction bounds: ' + name)
                relative = PurePosixPath(*path.parts[1:]).as_posix()
                target = output / relative
                with packed.extractfile(member) as source:
                    data = source.read()
                files[relative] = hashlib.sha256(data).hexdigest()
                if reused:
                    if target.is_symlink() or not target.is_file() or sha256(target) != files[relative]:
                        raise ValueError('directory source differs from its pinned archive: ' + name)
                else:
                    target.parent.mkdir(parents=True, exist_ok=True)
                    target.write_bytes(data)
                    target.chmod(0o755 if member.mode & 0o111 else 0o644)
        checksum = {'package': package['checksum'], 'files': files}
        manifest = output / '.cargo-checksum.json'
        if reused:
            actual = {p.relative_to(output).as_posix() for p in output.rglob('*') if p.is_file() or p.is_symlink()}
            if actual != set(files) | {'.cargo-checksum.json'} or json.loads(manifest.read_text()) != checksum:
                raise ValueError('directory source inventory/checksum differs: ' + name)
        else:
            manifest.write_text(json.dumps(checksum, sort_keys=True) + '\n')
            output.rename(destination)
    return {'package': name, 'archive_sha256': package['checksum'], 'files': len(files),
            'bytes': total, 'checksum_sha256': sha256(destination / '.cargo-checksum.json'), 'reused': reused}


def _outside_cargo_workspaces(root):
    if any((parent / 'Cargo.toml').exists() for parent in [root, *root.parents]):
        raise ValueError('native registry cache must be outside Cargo workspaces')


def _directory_source(manifest, lock, env, evidence, timeout, *, metadata_packages=(),
                      archive_root=None, build_std=True, additional_locks=()):
    root = REGISTRY
    _outside_cargo_workspaces(root)
    if root.is_symlink() or root.parent.is_symlink():
        raise ValueError('native registry cache must not be a symlink')
    deadline = time.monotonic() + timeout
    documents = [tomllib.loads(path.read_text()) for path in [lock, *additional_locks]]
    library = env.get('__CARGO_TESTS_ONLY_SRC_ROOT')
    if library and build_std:
        documents.append(tomllib.loads((Path(library) / 'Cargo.lock').read_text()))
    cargo_home = Path(env.get('CARGO_HOME', Path.home() / '.cargo')).expanduser().resolve()
    initial, _ = _registry_packages(documents)
    for package in initial.values():
        if package['name'] not in metadata_packages:
            continue
        name = package['name'] + '-' + package['version']
        archive = registry_archive(package, cargo_home=cargo_home, archive_root=archive_root,
            timeout=min(60, max(0.001, deadline - time.monotonic())), deadline=deadline)
        with tarfile.open(archive) as packed:
            documents.append(tomllib.loads(packed.extractfile(name + '/Cargo.lock').read().decode()))
    packages, duplicates = _registry_packages(documents)
    root.mkdir(parents=True, exist_ok=True)
    directory = root / 'packages'
    if directory.is_symlink():
        raise ValueError('native registry cache must not be a symlink')
    directory.mkdir(exist_ok=True)
    with (root / 'prepare.lock').open('a') as guard:
        fcntl.flock(guard, fcntl.LOCK_EX)
        with ThreadPoolExecutor(max_workers=4) as workers:
            records = list(workers.map(lambda package: _vendor_package(package, directory, cargo_home, deadline, archive_root), packages.values()))
    original_config = next((cargo_home / name for name in ('config', 'config.toml') if (cargo_home / name).is_file()), None)
    config = ('include = [' + json.dumps(str(original_config)) + ']\n') if original_config else ''
    config += ('[source.crates-io]\nreplace-with = "dross-native-locked"\n'
               '[source.dross-native-locked]\ndirectory = ' + json.dumps(str(directory)) + '\n')
    key = hashlib.sha256((str(cargo_home) + config + (sha256(original_config) if original_config else '')).encode()).hexdigest()
    home = root / 'homes' / key
    if (root / 'homes').is_symlink() or home.is_symlink():
        raise ValueError('private Cargo home must not be a symlink')
    home.mkdir(parents=True, exist_ok=True, mode=0o700)
    for original in cargo_home.iterdir() if cargo_home.exists() else []:
        if original.name in ('config', 'config.toml'):
            continue
        alias = home / original.name
        if alias.is_symlink():
            if alias.readlink() != original:
                raise ValueError('private Cargo home alias changed')
        elif alias.exists():
            raise ValueError('unexpected private Cargo home entry')
        else:
            alias.symlink_to(original, target_is_directory=original.is_dir())
    config_path = home / 'config.toml'
    if config_path.is_symlink():
        raise ValueError('private Cargo configuration must not be a symlink')
    if config_path.exists() and config_path.read_text() != config:
        raise ValueError('private Cargo configuration changed')
    if not config_path.exists():
        config_path.write_text(config)
        config_path.chmod(0o600)
    record = {'directory': str(directory), 'archive_root': str(archive_root or REGISTRY / 'archives'), 'packages': records, 'duplicate_identities': duplicates,
              'environment': {'CARGO_HOME': str(home)}, 'config_sha256': sha256(config_path),
              'original_config_sha256': sha256(original_config) if original_config else None}
    (evidence / 'directory-source.json').write_text(json.dumps(record, indent=2) + '\n')
    return record


def _prepare(manifest, lock, target, env, evidence, timeout, *, metadata_packages=(),
             archive_root=None, build_std=True, additional_manifests=()):
    graphs = [(manifest, lock), *additional_manifests]
    options = dict(metadata_packages=metadata_packages, archive_root=archive_root, build_std=build_std)
    record = {'passed': False, 'processes_reaped': False,
              'preparer': {'path': str(Path(__file__).resolve()), 'sha256': sha256(Path(__file__))},
              'preparation_attempts': [], 'caller_offline': env.get('CARGO_NET_OFFLINE')}

    def batch(base, effective_env, vendor=None):
        results = []
        if len(graphs) > 1:
            record['graphs'] = results
        for index, (selected, selected_lock) in enumerate(graphs):
            out = base if len(graphs) == 1 else base / ('graph-' + str(index))
            out.mkdir(parents=True)
            receipt = out / 'fetch.json'
            record['preparation_attempts'].append(str(receipt))
            try:
                result = _fetch_dependency_graphs(selected, selected_lock, target, effective_env,
                    out, timeout, vendor, **options)
            except BaseException:
                record['failed_graph'] = str(receipt)
                if len(graphs) == 1 and receipt.exists():
                    record.update(json.loads(receipt.read_text()))
                raise
            results.append(result)
        return results

    try:
        eligible = sys.platform == 'darwin' and all([_directory_source_allowed(selected, env)
                                                   for selected, _ in graphs])
        vendor = None
        if not eligible:
            results = batch(evidence / 'cargo-original', env)
        else:
            try:
                results = batch(evidence / 'cargo-offline', dict(env, CARGO_NET_OFFLINE='true'))
            except RuntimeError:
                failed = json.loads(Path(record['failed_graph']).read_text())
                if failed.get('active_graph'):
                    failed = json.loads(Path(failed['active_graph']).read_text())
                if not failed.get('attempts', [{}])[-1].get('cache_miss'):
                    raise
                (evidence / 'fetch.log').write_text('Preparing canonical locked Cargo directory sources.\n')
                vendor = _directory_source(manifest, lock, env, evidence, timeout,
                    additional_locks=[item[1] for item in additional_manifests], **options)
                results = batch(evidence / 'cargo-directory-source',
                    dict(env, **vendor['environment'], CARGO_NET_OFFLINE='true'), vendor)
        if len(graphs) == 1:
            record.update(results[0])
        for key in ('error', 'error_type', 'failed_graph'):
            record.pop(key, None)
        record['passed'] = True
        record['environment'] = {'CARGO_NET_OFFLINE': 'true'}
        if vendor:
            record['environment'].update(vendor['environment'])
            record.update(directory_source=str(evidence / 'directory-source.json'),
                          directory_source_sha256=sha256(evidence / 'directory-source.json'))
        return record
    except BaseException as error:
        record.update(passed=False, error=str(error), error_type=type(error).__name__)
        raise
    finally:
        record['processes_reaped'] = bool(record['preparation_attempts']) and all(Path(path).exists() and
            json.loads(Path(path).read_text()).get('processes_reaped') is True
            for path in record['preparation_attempts'])
        if not (evidence / 'fetch.log').exists():
            (evidence / 'fetch.log').write_text('Locked Cargo preparation: ' + str(record['preparation_attempts']) + '\n')
        (evidence / 'fetch.json').write_text(json.dumps(record, indent=2) + '\n')


def prepare(manifest, lock, target, env, evidence, timeout, *, metadata_packages=(),
            archive_root=None, build_std=True, additional_manifests=()):
    """Return only prepared offline build state, with actual child-reaping proof."""
    receipt = evidence / 'fetch.json'
    receipt.write_text(json.dumps({'passed': False, 'processes_reaped': False}) + '\n')
    try:
        record = _prepare(manifest, lock, target, env, evidence, timeout,
            metadata_packages=metadata_packages, archive_root=archive_root, build_std=build_std,
            additional_manifests=additional_manifests)
        if record.get('processes_reaped') is not True:
            raise RuntimeError('dependency preparation lacks process-reaping proof')
        return record
    except BaseException as error:
        record = json.loads(receipt.read_text())
        record.update(passed=False, error=str(error))
        receipt.write_text(json.dumps(record, indent=2) + '\n')
        raise


def prepare_many(graphs, target, env, evidence, timeout, *, build_std=False):
    """Prepare every locked graph under one unchanged caller policy/environment."""
    if not graphs:
        raise ValueError('at least one Cargo graph is required')
    manifest, lock = graphs[0]
    return prepare(manifest, lock, target, env, evidence, timeout,
                   build_std=build_std, additional_manifests=graphs[1:])


def validate_dependency_fetch(record):
    """Build scripts must not rewrite any prepared application or metadata lock."""
    for child in record.get('graphs', []):
        validate_dependency_fetch(child)
    for graph in ([record] if 'lock_path' in record else []) + list(record.get('binding_metadata', {}).values()):
        if sha256(Path(graph['lock_path'])) != graph['lock_sha256_before']:
            raise ValueError(f'compilation changed prepared dependency lock: {graph["lock_path"]}')
        library = graph.get('standard_library_lock')
        if library and sha256(Path(library['path'])) != library['sha256_before']:
            raise ValueError('compilation changed the prepared Rust library Cargo.lock')
    if record.get('directory_source'):
        path = Path(record['directory_source'])
        if sha256(path) != record['directory_source_sha256']:
            raise ValueError('prepared directory-source receipt changed')
        prepared = json.loads(path.read_text())
        _outside_cargo_workspaces(Path(prepared['directory']).parent)
        for package in prepared['packages']:
            root = Path(prepared['directory']) / package['package']
            checksum = root / '.cargo-checksum.json'
            if root.is_symlink() or checksum.is_symlink() or sha256(checksum) != package['checksum_sha256']:
                raise ValueError('prepared directory-source checksum changed')
            files = json.loads(checksum.read_text())['files']
            if (any(p.is_symlink() for p in root.rglob('*'))
                    or {p.relative_to(root).as_posix() for p in root.rglob('*') if p.is_file()} != set(files) | {'.cargo-checksum.json'}
                    or any(sha256(root / name) != expected for name, expected in files.items())):
                raise ValueError('compilation changed prepared directory-source files')
