"""Indite persistent boot files; mac_remote helpers are supplied by the caller."""
import mmap
import struct
import tarfile

STORE = Path('/var/lib/dross/indite')
STUB = Path('/boot/efi/EFI/dross/BOOTX64.EFI')
GRUBENV = Path('/boot/grub/grubenv')
BOOT_ID = Path('/proc/sys/kernel/random/boot_id')
# The one desktop graph's modules; the launcher's programs (the terminal, six and the rest) are one pack
# (desktop_graph.launcher_packs).
FULL_MODULES = {'dross.elf', 'init', 'pcid', 'usbd', 'fsd', 'unixd', 'gpud',
                'rootfs.tar', 'init.conf', 'apps.conf', 'oscar-windowd-gpu',
                'oscar-launcher', 'oscar-session', 'launcher-programs.pack'}


def ordinary_image(path, source=None):
    """Read the embedded bundle, rather than matching strings inside executables."""
    with path.open('rb') as stream, mmap.mmap(stream.fileno(), 0, access=mmap.ACCESS_READ) as data:
        if data[:2] != b'MZ': raise ValueError('not an EFI executable')
        start = data.find(b'DROSSBND')
        if start < 0: raise ValueError('missing standalone bundle')
        at = start+8; modules = {}
        while True:
            if at+2 > len(data): raise ValueError('truncated bundle')
            n = struct.unpack_from('<H', data, at)[0]
            if not n: break
            if n > 31 or at+10+n > len(data): raise ValueError('invalid module name')
            name = data[at+2:at+2+n].decode('ascii')
            size = struct.unpack_from('<Q', data, at+2+n)[0]
            begin = at+10+n; end = begin+size
            if end > len(data) or name in modules: raise ValueError('invalid bundle extent or duplicate')
            if not re.fullmatch(r'[A-Za-z0-9_.-]+', name): raise ValueError('unsafe module name')
            if name in ('boot.trace', 'entropy.seed', 'boot.return', 'boot.return.status', 'watchdog.seconds'):
                raise ValueError('persistent image contains test/boot policy module: '+name)
            modules[name] = {'offset': begin, 'bytes': size}
            at = end
            if len(modules) > 64: raise ValueError('too many modules')
        if not FULL_MODULES.issubset(modules): raise ValueError('incomplete desktop bundle')
    if source is not None:
        class Bounded:
            def __init__(self, stream, remaining): self.stream, self.remaining = stream, remaining
            def read(self, size=-1):
                size = self.remaining if size < 0 else min(size, self.remaining)
                data = self.stream.read(size); self.remaining -= len(data); return data
        found = []
        with path.open('rb') as stream:
            module = modules['rootfs.tar']; stream.seek(module['offset'])
            with tarfile.open(fileobj=Bounded(stream,module['bytes']), mode='r|') as archive:
                for member in archive:
                    if member.name.lstrip('./') != 'etc/dross-build.json': continue
                    if not member.isfile() or not 0 < member.size <= 16384: raise ValueError('invalid build manifest')
                    found.append(json.load(archive.extractfile(member)))
        if len(found) != 1 or found[0].get('source_sha') != source:
            raise ValueError('embedded build source does not match requested source')
    return modules


def plain(path):
    if path.is_symlink() or not path.is_file() or path.resolve() != path:
        raise ValueError('expected regular non-symlink file: '+str(path))


def store():
    # No installer path may escape through an existing symlink.
    for path in (Path('/var'), Path('/var/lib'), Path('/var/lib/dross'), STORE):
        if not path.exists(): path.mkdir(mode=0o700)
        if path.is_symlink() or not path.is_dir() or path.resolve() != path or path.stat().st_uid != 0:
            raise ValueError('unsafe installation directory')
    identity = cmd(['findmnt', '-nro', 'UUID,FSTYPE', '--target', str(STORE)]).split()
    if len(identity) != 2 or identity[1] != 'ext4': raise ValueError('installation requires Linux ext4')
    return identity[0]


def unchanged(before):
    current = inspect_host('indite', 'current-kernel-one-shot')
    if current != {k:before[k] for k in current}: raise ValueError('host changed since baseline')
    return current


def sync_file(path):
    with path.open('rb') as stream: os.fsync(stream.fileno())


def save_json(path, value):
    temp = path.with_name(path.name+'.new')
    created = False
    try:
        with temp.open('x') as stream:
            created = True
            json.dump(value, stream, indent=2); stream.write('\n'); stream.flush(); os.fsync(stream.fileno())
        temp.replace(path); cmd(['sync', '-f', str(path.parent)])
    finally:
        if created and temp.exists(): temp.unlink()


def receive(path, size, expected):
    with path.open('xb') as stream:
        remaining = size
        while remaining:
            part = sys.stdin.buffer.read(min(4 << 20, remaining))
            if not part: raise ValueError('truncated input')
            stream.write(part); remaining -= len(part)
        stream.flush(); os.fsync(stream.fileno())
    if path.stat().st_size != size or digest(path) != expected: raise ValueError('input hash mismatch')


def baseline(config):
    info = take_snapshot({**config, 'target':'indite'})
    plain(STUB)
    if cmd(['findmnt', '-nro', 'UUID,FSTYPE', '/']).split() != [info['root_uuid'], 'ext4']:
        raise ValueError('Linux root is not ext4')
    return info


def install(config):
    before = config['before']; unchanged(before)
    if file_inventory(Path('/boot/efi')) != before['esp_files']: raise ValueError('EFI volume changed')
    plain(STUB)
    if store() != before['root_uuid']: raise ValueError('installation directory is not on Linux root')
    # Retain every previous release/backup. Only this transaction's two names are replaced.
    releases = STORE/'releases'; backups = STORE/'backups'
    for path in (releases, backups):
        path.mkdir(mode=0o700, exist_ok=True)
        if path.is_symlink() or path.resolve() != path: raise ValueError('unsafe store path')
    folder = releases/config['token']; folder.mkdir(mode=0o700)
    backup = backups/config['token']; backup.mkdir(mode=0o700)
    old = backup/'BOOTX64.EFI'; shutil.copyfile(STUB, old); sync_file(old)
    if digest(old) != before['esp_files']['EFI/dross/BOOTX64.EFI']['sha256']:
        raise ValueError('stub backup hash differs from baseline')
    prior_current = STORE/'current.json'
    if prior_current.exists():
        plain(prior_current); shutil.copyfile(prior_current, backup/'current.json'); sync_file(backup/'current.json')
    save_json(backup/'baseline.json', before)
    loader = folder/'BOOTX64.EFI'; image = folder/'DROSS.EFI'
    temp = STUB.with_name('BOOTX64.EFI.'+config['token']+'.new')
    switched = False
    try:
        stats = os.statvfs(STORE)
        if stats.f_bavail*stats.f_frsize < config['size']+config['loader_size']+(32 << 20):
            raise ValueError('insufficient Linux space')
        receive(loader, config['loader_size'], config['loader_sha256'])
        receive(image, config['size'], config['sha256'])
        if sys.stdin.buffer.read(1): raise ValueError('trailing input')
        modules = ordinary_image(image, config['source'])
        stats = os.statvfs('/boot/efi')
        if stats.f_bavail*stats.f_frsize < config['loader_size']+config['size']+(16 << 20):
            raise ValueError('installation would leave insufficient space for canonical temporary EFI')
        unchanged(before)
        if file_inventory(Path('/boot/efi')) != before['esp_files']: raise ValueError('EFI volume changed during staging')
        shutil.copyfile(loader, temp); sync_file(temp)
        if digest(temp) != config['loader_sha256']: raise ValueError('staged loader mismatch')
        temp.replace(STUB); switched = True; cmd(['sync', '-f', str(STUB)])
        expected = dict(before['esp_files'])
        expected['EFI/dross/BOOTX64.EFI'] = {'bytes':config['loader_size'], 'sha256':config['loader_sha256']}
        if file_inventory(Path('/boot/efi')) != expected: raise ValueError('unexpected EFI change')
        unchanged(before)
        receipt = {'format':'dross-indite-install-v1', 'token':config['token'], 'source':config['source'],
                   'image':str(image), 'size':config['size'], 'sha256':config['sha256'],
                   'loader':str(loader), 'loader_size':config['loader_size'], 'loader_sha256':config['loader_sha256'],
                   'old_stub':str(old), 'old_stub_sha256':digest(old), 'before':before,
                   'installed_esp_files':expected, 'modules':modules}
        save_json(folder/'receipt.json', receipt)
        save_json(STORE/'current.json', receipt)
        return receipt
    except BaseException:
        if switched:
            rollback_temp = STUB.with_name('BOOTX64.EFI.'+config['token']+'.rollback')
            shutil.copyfile(old, rollback_temp); sync_file(rollback_temp); rollback_temp.replace(STUB)
            cmd(['sync', '-f', str(STUB)])
            prior_current = backup/'current.json'
            if prior_current.exists():
                restore_current = STORE/'current.json.rollback'
                shutil.copyfile(prior_current, restore_current); sync_file(restore_current)
                restore_current.replace(STORE/'current.json')
            elif (STORE/'current.json').exists():
                (STORE/'current.json').unlink()
            cmd(['sync', '-f', str(STORE)])
        if temp.exists(): temp.unlink()
        # Failed inputs and transaction records remain on ext4 for inspection.
        if file_inventory(Path('/boot/efi')) != before['esp_files']:
            raise RuntimeError('installer rollback did not restore the EFI inventory')
        raise


def installed(receipt):
    if receipt.get('format') != 'dross-indite-install-v1' or not re.fullmatch('[0-9a-f]{32}', receipt['token']):
        raise ValueError('invalid installation receipt')
    if store() != receipt['before']['root_uuid']: raise ValueError('Linux filesystem identity changed')
    plain(STORE/'current.json')
    if json.loads((STORE/'current.json').read_text()) != receipt: raise ValueError('receipt is not current')
    folder = STORE/'releases'/receipt['token']
    for name, size, sha in [('DROSS.EFI', receipt['size'], receipt['sha256']),
                            ('BOOTX64.EFI', receipt['loader_size'], receipt['loader_sha256'])]:
        path = folder/name; plain(path)
        if path.stat().st_size != size or digest(path) != sha: raise ValueError('installed file changed: '+name)
    if receipt['image'] != str(folder/'DROSS.EFI') or receipt['loader'] != str(folder/'BOOTX64.EFI'):
        raise ValueError('installation paths differ')
    ordinary_image(folder/'DROSS.EFI', receipt['source']); plain(STUB)
    if digest(STUB) != receipt['loader_sha256']: raise ValueError('installed EFI stub changed')
    if file_inventory(Path('/boot/efi')) != receipt['installed_esp_files']: raise ValueError('EFI inventory differs')


def select(config):
    receipt = config['receipt']; installed(receipt)
    current = baseline({'token':receipt['token'], 'size':receipt['size']})
    for key in ('hostname', 'kernel', 'root_uuid', 'boot_order', 'efibootmgr', 'grub_files',
                'grub_file_snapshots', 'grub_custom_cfg', 'linux_entry', 'disk', 'esp', 'mounts'):
        if current[key] != receipt['before'][key]: raise ValueError('installation baseline changed: '+key)
    try:
        cmd(['grub-reboot', 'dross'])
        env = dict(line.split('=',1) for line in cmd(['grub-editenv','/boot/grub/grubenv','list']).splitlines() if '=' in line)
        expected = {**current['grub_env'], 'next_entry':'dross'}
        if env != expected: raise ValueError('installed boot selection mismatch')
        if cmd(['efibootmgr','-v']) != current['efibootmgr']: raise ValueError('EFI settings changed')
    except BaseException:
        prior = base64.b64decode(current['grub_env_base64'])
        with GRUBENV.open('r+b') as stream:
            stream.seek(0); stream.write(prior); stream.truncate(); stream.flush(); os.fsync(stream.fileno())
        raise
    return {'selected':'dross', 'source':receipt['source'], 'sha256':receipt['sha256'], 'before':current,
            'return_selector':current['linux_entry']['selector'],
            'selected_grub_env_base64':base64.b64encode(GRUBENV.read_bytes()).decode()}


def unselect(config):
    receipt = config['receipt']; selection = config['selection']; before = selection['before']
    installed(receipt)
    if selection['source'] != receipt['source'] or selection['sha256'] != receipt['sha256'] or selection['selected'] != 'dross':
        raise ValueError('selection does not belong to installation')
    if (cmd(['hostname']) != before['hostname'] or cmd(['uname','-r']) != before['kernel'] or
        cmd(['findmnt','-nro','UUID','/']) != before['root_uuid'] or
        BOOT_ID.read_text().strip() != before['boot_id']):
        raise ValueError('not the same preboot Linux session')
    if cmd(['efibootmgr','-v']) != before['efibootmgr']: raise ValueError('EFI settings changed')
    files = {'defaults':digest('/etc/default/grub'), 'cfg':digest('/boot/grub/grub.cfg')}
    if files != before['grub_files']: raise ValueError('GRUB files changed')
    custom = read_custom_state(before['return_policy'], files, before['linux_entry'], before['kernel'], before['root_uuid'])
    if custom != before['grub_custom_cfg']: raise ValueError('custom configuration changed')
    plain(GRUBENV)
    selected = base64.b64decode(selection['selected_grub_env_base64'], validate=True)
    if len(selected) > 65536 or GRUBENV.read_bytes() != selected: raise ValueError('selected GRUB environment changed')
    env = dict(line.split('=',1) for line in cmd(['grub-editenv','/boot/grub/grubenv','list']).splitlines() if '=' in line)
    if env != {**before['grub_env'], 'next_entry':'dross'}: raise ValueError('foreign GRUB selection')
    prior = base64.b64decode(before['grub_env_base64'], validate=True)
    with GRUBENV.open('r+b') as stream:
        stream.seek(0); stream.write(prior); stream.truncate(); stream.flush(); os.fsync(stream.fileno())
    cmd(['sync','-f',str(GRUBENV)])
    if GRUBENV.read_bytes() != prior: raise ValueError('selection rollback failed')
    # Full canonical host proof becomes available again after removing next_entry.
    unchanged(before)
    return {'unselected':True, 'boot_id':before['boot_id'], 'grub_restored':True}


def rollback(config):
    receipt = config['receipt']; installed(receipt)
    current = inspect_host('indite', 'current-kernel-one-shot')
    for key in ('kernel','root_uuid','efibootmgr','grub_files','grub_custom_cfg','linux_entry','disk','esp'):
        if current[key] != receipt['before'][key]: raise ValueError('rollback baseline changed: '+key)
    backup = STORE/'backups'/receipt['token']; old = backup/'BOOTX64.EFI'; plain(old)
    if str(old) != receipt['old_stub'] or digest(old) != receipt['old_stub_sha256']:
        raise ValueError('backup changed')
    temp = STUB.with_name('BOOTX64.EFI.'+receipt['token']+'.rollback')
    shutil.copyfile(old, temp); sync_file(temp); temp.replace(STUB); cmd(['sync','-f',str(STUB)])
    if file_inventory(Path('/boot/efi')) != receipt['before']['esp_files']: raise ValueError('rollback inventory differs')
    if (backup/'current.json').exists():
        save_json(STORE/'current.json', json.loads((backup/'current.json').read_text()))
    else:
        (STORE/'current.json').unlink(); cmd(['sync','-f',str(STORE)])
    return {'restored':True, 'stub_sha256':digest(STUB), 'retained_release':receipt['image']}


def main():
    action = sys.argv[1]; config = json.loads(sys.argv[2])
    if not re.fullmatch('[0-9a-f]{32}', config.get('token', '')): raise ValueError('invalid transaction token')
    result = {'baseline':baseline, 'install':install, 'select':select, 'unselect':unselect, 'rollback':rollback}[action](config)
    print(json.dumps(result))


if __name__ == '__main__': main()
