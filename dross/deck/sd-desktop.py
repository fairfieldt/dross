#!/usr/bin/env python3
"""Package a retained production desktop for the exact qualification SD layout.

Only regular build inputs and new output files are used. This never installs,
selects a boot, accesses physical media, or changes the app/tool namespace.
A root Linux build uses its own new loop image to preserve captured timestamps.
"""
import argparse
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import re
import struct
import subprocess

from build import package

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location('sd_card', HERE / 'sd-card.py')
card = importlib.util.module_from_spec(spec)
spec.loader.exec_module(card)
spec = importlib.util.spec_from_file_location('sd_state', HERE / 'sd-state.py')
state = importlib.util.module_from_spec(spec)
spec.loader.exec_module(state)
EFI_PATH = 'EFI/DROSS/SD-DROSS.EFI'
PRODUCTION_EFI_PATH = 'EFI/DROSS/SD-PRODUCTION.EFI'


def digest(path):
    h = hashlib.sha256()
    with path.open('rb') as stream:
        while chunk := stream.read(8 << 20):
            h.update(chunk)
    return h.hexdigest()


def read_bundle(path, expected, manifest):
    if path.is_symlink() or not path.is_file() or digest(path) != expected:
        raise ValueError('desktop bundle does not match its reviewed hash')
    files = {}
    with path.open('rb') as stream:
        if stream.read(8) != b'DROSSBND':
            raise ValueError('invalid desktop bundle')
        while True:
            encoded = stream.read(2)
            if len(encoded) != 2:
                raise ValueError('truncated bundle')
            length, = struct.unpack('<H', encoded)
            if not length:
                break
            name = stream.read(length).decode()
            encoded = stream.read(8)
            if len(encoded) != 8 or name in files or '/' in name:
                raise ValueError('invalid or duplicate bundle module')
            size, = struct.unpack('<Q', encoded)
            data = stream.read(size)
            if len(data) != size or manifest.get(name) != {
                    'bytes': size, 'sha256': hashlib.sha256(data).hexdigest()}:
                raise ValueError(f'unverified module: {name}')
            files[name] = data
        if stream.read():
            raise ValueError('trailing bundle bytes')
    if set(manifest) != set(files) | {'DROSS.EFI'}:
        raise ValueError('manifest and bundle module sets differ')
    return files


def sd_config(config, sd_image, source, finite, namespace=None):
    if not re.fullmatch('[0-9a-f]{40}', source) or source.encode() not in sd_image:
        raise ValueError('SD module must contain its exact archived source')
    lines = config.decode().splitlines()
    for required in ['service oscar-launcher ', 'native oscar-session ', 'native oscar-keyboard ',
                     'broker @fsadmin=admin/files @netadmin=admin/net ']:
        if not any(x.startswith(required) for x in lines):
            raise ValueError('input lacks the full production desktop namespace')
    if lines.count('mount root /disk') != 1 or any(x.startswith('native sdhcid ') for x in lines):
        raise ValueError('expected the existing USB desktop data mount')
    usb = [i for i, x in enumerate(lines) if x.startswith('native usbd ') and '@disk=block' in x.split()]
    fsd = [i for i, x in enumerate(lines) if x.startswith('native fsd ') and '@disk=block' in x.split()]
    if len(usb) != 1 or len(fsd) != 1:
        raise ValueError('expected one USB owner and one fsd client')
    if any('@disk=block' in x.split() for i, x in enumerate(lines) if i not in usb + fsd):
        raise ValueError('unexpected block-channel owner')
    if any(x.startswith(('reboot', 'sleep 30000')) for x in lines):
        raise ValueError('input must be the production desktop')
    lines[usb[0]] = ' '.join(x for x in lines[usb[0]].split() if x != '@disk=block')
    if any(x.startswith('%uuid=') for x in lines[fsd[0]].split()):
        raise ValueError('input filesystem already has a UUID policy')
    lines[fsd[0]] += f' %uuid={card.FS_UUID}'
    if namespace is not None:
        if namespace != state.NAMESPACE:
            raise ValueError('unexpected captured USB namespace')
        replacements = [('%files-root=/home', '%files-root=/' + namespace + '/home'),
                        ('%source-root=/src', '%source-root=/' + namespace + '/src'),
                        ('%source-path=/disk/src', '%source-path=/disk/' + namespace + '/src'),
                        ('%quake=/disk/quake', '%quake=/disk/' + namespace + '/quake')]
        assets = [token for line in lines for token in line.split() if token.startswith('%assets-root=')]
        if assets:
            if assets != ['%assets-root=/quake']:
                raise ValueError('expected one production Quake assets root')
            replacements.append(('%assets-root=/quake', '%assets-root=/' + namespace + '/quake'))
        for before, after in replacements:
            if sum(line.count(before) for line in lines) != 1:
                raise ValueError('desktop namespace field is missing or repeated: ' + before)
            lines = [line.replace(before, after) for line in lines]
    sd = (f'native sdhcid @disk=block @module/sdhcid=self-image %source={source} '
          f'%module-sha={hashlib.sha256(sd_image).hexdigest()} %module-bytes={len(sd_image)}')
    lines.insert(usb[0], sd)
    feeders = [i for i, x in enumerate(lines) if x == 'native deck-watchdog @watchdog=resource/physical']
    if len(feeders) != 1:
        raise ValueError('expected the standard production watchdog feeder')
    if finite:
        # The full desktop starts; its normal exit unmounts Unix filesystems.
        # The unchanged firmware watchdog also remains available if startup hangs.
        lines.pop(feeders[0])
        lines += ['sleep 30000', 'reboot']
    return ('\n'.join(lines) + '\n').encode()


def tree_manifest(root):
    result = {}
    for base, dirs, files in os.walk(root, followlinks=False):
        for name in sorted(dirs + files):
            path = Path(base) / name
            relative = path.relative_to(root).as_posix()
            status = path.lstat()
            entry = {'mode': status.st_mode & 0o7777, 'uid': status.st_uid,
                     'gid': status.st_gid, 'mtime_ns': status.st_mtime_ns}
            if path.is_symlink():
                entry.update(type='symlink', target=os.readlink(path))
            elif path.is_dir():
                entry.update(type='directory')
            elif path.is_file():
                entry.update(type='file', bytes=status.st_size, sha256=digest(path))
            else:
                raise ValueError(f'non-file input: {relative}')
            result[relative] = entry
    return result


def make_data(tree, output, record):
    # Pick a power-of-two seed from actual allocated file blocks, inode tables,
    # a journal and 25% work space. Full-partition installation is a separate step.
    files = [v for v in record.values() if v['type'] == 'file']
    content = sum((v['bytes'] + 4095) // 4096 * 4096 for v in files)
    need = content + len(record) * 4096 + (128 << 20)
    size = 1 << ((need * 5 // 4 - 1).bit_length())
    if size > (card.DATA_END - card.DATA_START) * 512:
        raise ValueError('desktop data does not fit the exact card data partition')
    # Populate from the verified snapshot directly, including ownership,
    # timestamps, hard links and extended attributes. No user source is rewritten.
    with output.open('xb') as stream:
        stream.truncate(size)
    commands = [
        ['/usr/sbin/mkfs.ext4', '-q', '-F', '-b', '4096', '-U', card.FS_UUID, '-m', '0',
         '-O', '^orphan_file,^metadata_csum_seed',
         '-E', 'lazy_itable_init=0,lazy_journal_init=0,root_owner=0:0',
         '-L', 'DROSS_DATA', '-d', tree, output],
    ]
    for argv in commands:
        subprocess.run([str(x) for x in argv], check=True)
    restore_fractional_times(output, record)
    subprocess.run(['/usr/sbin/e2fsck', '-fn', output], check=True)
    if tree_manifest(tree) != record:
        raise ValueError('desktop data changed while preparing its image')
    return size


def restore_fractional_times(image, record):
    # mke2fs -d truncated five captured user mtimes to seconds in
    # results/deck-sd-desktop-20261108/state-image-audit.json. Use the standard
    # ext4/utimens path on this newly created offline image, never the source.
    fractional = [(name, entry['mtime_ns']) for name, entry in record.items()
                  if entry['mtime_ns'] % 1_000_000_000]
    if not fractional:
        return
    if os.geteuid() != 0 or image.is_symlink() or not image.is_file():
        raise ValueError('offline image timestamp preservation requires a root Linux build')
    mount = image.parent / '.metadata-mount'
    mount.mkdir(mode=0o700, exist_ok=False)
    loop, mounted = None, False
    try:
        loop = subprocess.check_output(['losetup', '--find', '--show', '--nooverlap', str(image)], text=True).strip()
        if not re.fullmatch('/dev/loop[0-9]+', loop):
            raise ValueError('unexpected owned loop device')
        backing = Path('/sys/class/block') / Path(loop).name / 'loop/backing_file'
        if Path(backing.read_text().strip()).resolve() != image.resolve():
            raise ValueError('loop does not refer to the new owned image')
        subprocess.run(['mount', '-t', 'ext4', '-o', 'rw,nosuid,nodev,noexec', loop, str(mount)], check=True)
        mounted = True
        for name, expected in fractional:
            path = mount / name
            current = path.lstat()
            os.utime(path, ns=(current.st_atime_ns, expected), follow_symlinks=False)
            if path.lstat().st_mtime_ns != expected:
                raise ValueError('offline image timestamp differs: ' + name)
        subprocess.run(['sync', '-f', str(mount)], check=True)
    finally:
        if mounted:
            subprocess.run(['umount', str(mount)], check=True)
        mount.rmdir()
        if loop is not None:
            subprocess.run(['losetup', '-d', loop], check=True)
    (image.parent / 'fractional-times.json').write_text(json.dumps({
        'restored_entries': len(fractional), 'owned_loop_detached': True,
        'own_mount_absent': not mount.exists(), 'source_not_written': True}, indent=2) + '\n')


def make_esp(efi, output, mtools, profile='finite'):
    paths = {'finite': EFI_PATH, 'production': PRODUCTION_EFI_PATH}
    if profile not in paths:
        raise ValueError('expected finite or production ESP profile')
    path = paths[profile]
    if efi.stat().st_size + (16 << 20) > (card.DATA_START - card.ESP_START) * 512:
        raise ValueError('EFI exceeds the exact ESP capacity')
    with output.open('xb') as stream:
        stream.truncate((card.DATA_START - card.ESP_START) * 512)
    subprocess.run(['/usr/sbin/mkfs.vfat', '-F', '32', '-n', 'DROSS_ESP', '-i', '53443634', str(output)], check=True)
    subprocess.run([mtools / 'mmd', '-i', output, '::/EFI', '::/EFI/DROSS'], check=True)
    subprocess.run([mtools / 'mcopy', '-i', output, efi, '::/' + path], check=True)
    with subprocess.Popen([mtools / 'mtype', '-i', output, '::/' + path],
                          stdout=subprocess.PIPE) as reader:
        actual = hashlib.file_digest(reader.stdout, 'sha256').hexdigest()
        if reader.wait() != 0 or actual != digest(efi):
            raise ValueError('packaged EFI readback differs: ' + path)
    # The tested firmware promoted a removable fallback ahead of SteamOS.
    # See results/deck-sd-main-functional-20261108/controller-deploy-a56/.
    # Both profiles use explicit paths; registration and boot acceptance are separate.
    absent = subprocess.run([mtools / 'mdir', '-i', output, '::/EFI/BOOT/BOOTX64.EFI'], capture_output=True)
    if absent.returncode == 0:
        raise ValueError('unexpected removable fallback loader')
    return path


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('--desktop', type=Path, required=True)
    p.add_argument('--desktop-bundle-sha256', required=True)
    p.add_argument('--sdhcid', type=Path, required=True)
    p.add_argument('--sd-source-sha', required=True)
    p.add_argument('--source-sha', required=True, help='archived packaging source commit')
    p.add_argument('--state', type=Path, required=True, help='verified stopped USB snapshot prepared by sd-state.py')
    p.add_argument('--out', type=Path, required=True)
    p.add_argument('--target', type=Path, required=True, help='new, own regenerable loader target')
    p.add_argument('--mtools', type=Path, required=True)
    a = p.parse_args()
    if not re.fullmatch('[0-9a-f]{40}', a.source_sha):
        p.error('source-sha must name the archived packaging commit')
    a.out.mkdir(mode=0o700, exist_ok=False)
    if a.target.exists():
        p.error('target must be a new owned build directory')
    os.umask(0o077)
    manifest = json.loads((a.desktop / 'manifest.json').read_text())
    original = read_bundle(a.desktop / 'bundle', a.desktop_bundle_sha256, manifest)
    apps = json.loads((a.desktop / 'apps-manifest.json').read_text())
    if manifest['apps.conf']['sha256'] != apps['catalog_sha256']:
        raise ValueError('desktop catalog differs from its production manifest')
    for name, expected in apps['programs'].items():
        if manifest[name] != expected:
            raise ValueError('desktop app does not match its production catalog')
    captured = json.loads((a.state / 'state.json').read_text())
    if not captured['passed'] or not captured['preserved_current_USB_state'] or captured['namespace'] != state.NAMESPACE:
        raise ValueError('the current captured USB state is required; factory-empty home is not a migration')
    if digest(a.state / 'state-files.json') != captured['state_files_sha256']:
        raise ValueError('captured state manifest changed')
    tree = a.state / 'tree'
    expected_state = json.loads((a.state / 'state-files.json').read_text())
    if state.inventory(tree / state.NAMESPACE) != expected_state:
        raise ValueError('captured user files or metadata changed')
    record = tree_manifest(tree)
    for path in ['home', 'src', 'tools', 'quake/id1/pak0.pak']:
        if state.NAMESPACE + '/' + path not in record:
            raise ValueError(f'production data namespace lacks {path}')
    data = a.out / 'data-ext4.img'
    size = make_data(tree, data, record)
    (a.out / 'data-tree.json').write_text(json.dumps(record, indent=2) + '\n')
    sd_image = a.sdhcid.read_bytes()
    outputs = {}
    for profile in ['finite', 'production']:
        out = a.out / profile
        out.mkdir(mode=0o700)
        files = dict(original)
        files.pop('boot.trace', None)  # trace also writes NVRAM; ordinary boot must not.
        files['sdhcid'] = sd_image
        files['init.conf'] = sd_config(files['init.conf'], sd_image, a.sd_source_sha, profile == 'finite', state.NAMESPACE)
        files['rootfs.tar'], root_changes = state.rebase_root(files['rootfs.tar'])
        (out / 'init.conf').write_bytes(files['init.conf'])
        package(files, a.target / profile, out)
        path = make_esp(out / 'DROSS.EFI', out / 'esp-fat32.img', a.mtools,
                        profile=profile)
        outputs[profile] = {
            name: {'bytes': (out / name).stat().st_size, 'sha256': digest(out / name)}
            for name in ['DROSS.EFI', 'bundle', 'manifest.json', 'esp-fat32.img']}
        outputs[profile]['efi_path'] = path
        outputs[profile]['removable_fallback'] = False
    primary, backup = card.tables()
    (a.out / 'gpt-primary.bin').write_bytes(primary)
    (a.out / 'gpt-backup.bin').write_bytes(backup)
    result = dict(packaging_source=a.source_sha, desktop_source=apps['source_sha'],
                  desktop_bundle_sha256=a.desktop_bundle_sha256, sd_source=a.sd_source_sha,
                  sd_module_sha256=hashlib.sha256(sd_image).hexdigest(), layout=card.plan(),
                  user_overlay=captured, namespace=state.NAMESPACE, runtime_namespace_changes=root_changes,
                  efi_paths={profile: info['efi_path'] for profile, info in outputs.items()},
                  removable_fallback=False, data_seed_bytes=size,
                  data_seed_sha256=digest(data), full_partition_capacity_claimed=False,
                  profiles=outputs, physical_installed=False)
    (a.out / 'sd-desktop.json').write_text(json.dumps(result, indent=2) + '\n')


if __name__ == '__main__':
    main()
