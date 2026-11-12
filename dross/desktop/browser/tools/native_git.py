"""Revision-verified private Git archives for native source replacements."""
import hashlib
import json
from pathlib import Path
import subprocess
import tarfile


def blob_id(data):
    return hashlib.sha1(b'blob ' + str(len(data)).encode() + b'\0' + data).hexdigest()


def archive_from_git(inputs, out, evidence):
    """Never read or modify Cargo's shared Git checkouts or object databases."""
    repository = out / 'native-git' / (inputs['git_name'] + '.git')
    repository.parent.mkdir(parents=True, exist_ok=True)
    commands = []
    log_path = evidence / (inputs['git_name'] + '-git.log')
    with log_path.open('w') as log:
        def run(arguments, capture=False):
            command = ['git', *arguments]
            commands.append(command)
            log.write(json.dumps(command) + '\n')
            log.flush()
            return subprocess.run(command, stdout=subprocess.PIPE if capture else log,
                                  stderr=log, check=True).stdout
        if not repository.exists():
            run(['init', '--bare', str(repository)])
        prefix = ['--git-dir', str(repository)]
        present = subprocess.run(['git', *prefix, 'cat-file', '-e', inputs['git_revision'] + '^{commit}'],
                                 stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL).returncode == 0
        if not present:
            run([*prefix, 'fetch', '--no-tags', '--depth=1', inputs['git_url'], inputs['git_revision']])
        revision = run([*prefix, 'rev-parse', inputs['git_revision'] + '^{commit}'], True).decode().strip()
        if revision != inputs['git_revision']:
            raise ValueError('private Git source resolved to a different revision')
        run([*prefix, 'fsck', '--full', '--strict'])
        tree = run([*prefix, 'rev-parse', revision + '^{tree}'], True).decode().strip()
        entries = run([*prefix, 'ls-tree', '-rz', '--full-tree', revision], True)
        expected = {}
        for entry in entries.split(b'\0'):
            if not entry:
                continue
            metadata, name = entry.split(b'\t', 1)
            mode, kind, oid = metadata.decode().split()
            if kind != 'blob' or mode not in ['100644', '100755', '120000']:
                raise ValueError(f'unsupported pinned Git entry: {mode} {kind} {name!r}')
            expected[name.decode()] = {'mode': mode, 'blob': oid}
        archive = out / 'native-downloads' / (inputs['directory'] + '.tar')
        archive.parent.mkdir(parents=True, exist_ok=True)
        command = ['git', '-c', 'core.attributesFile=/dev/null', '-c', 'tar.umask=0022',
                   *prefix, 'archive', '--format=tar', '--prefix=' + inputs['directory'] + '/', revision]
        commands.append(command)
        temporary = archive.with_suffix('.part')
        with temporary.open('wb') as packed:
            subprocess.run(command, stdout=packed, stderr=log, check=True)
        found = set()
        with tarfile.open(temporary) as packed:
            for member in packed:
                if member.isdir():
                    continue
                archive_prefix = inputs['directory'] + '/'
                if not member.name.startswith(archive_prefix):
                    raise ValueError('unexpected native Git archive prefix')
                name = member.name[len(archive_prefix):]
                if name not in expected or name in found:
                    raise ValueError(f'unexpected/duplicate native Git archive entry: {name}')
                found.add(name)
                item = expected[name]
                if item['mode'] == '120000':
                    if not member.issym():
                        raise ValueError(f'Git symlink changed type: {name}')
                    data = member.linkname.encode()
                else:
                    if not member.isfile() or bool(member.mode & 0o111) != (item['mode'] == '100755'):
                        raise ValueError(f'Git file changed type/mode: {name}')
                    data = packed.extractfile(member).read()
                if blob_id(data) != item['blob']:
                    raise ValueError(f'Git archive blob differs from pinned tree: {name}')
        if found != expected.keys():
            raise ValueError('native Git archive omitted pinned tree entries')
        temporary.replace(archive)
    identity = {'url': inputs['git_url'], 'revision': revision, 'tree': tree,
                'files_verified': len(expected),
                'archive_sha256': hashlib.sha256(archive.read_bytes()).hexdigest()}
    (evidence / (inputs['git_name'] + '-git.json')).write_text(
        json.dumps(dict(identity, commands=commands), indent=2) + '\n')
    return archive, identity
