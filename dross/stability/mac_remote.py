"""Leased host-side EFI operations for Indite and Enlight.

GRUB selector functions are supplied from mac_grub.py. No partition formatting,
firmware writes or power operations are performed.
"""
import base64
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys


def cmd(args, timeout=60):
    r = subprocess.run(args, capture_output=True, text=True, timeout=timeout)
    if r.returncode: raise RuntimeError(f'{args[0]} exit {r.returncode}: {r.stderr}')
    return r.stdout.strip()


def digest(path):
    with Path(path).open('rb') as f: return hashlib.file_digest(f, 'sha256').hexdigest()


def file_inventory(mount):
    result = {}; total = 0
    for p in sorted(mount.rglob('*')):
        if p.is_symlink(): raise ValueError('symlink on EFI volume')
        if p.is_dir(): continue
        if not p.is_file(): raise ValueError('nonregular EFI file')
        total += p.stat().st_size
        if total > 2 << 30: raise ValueError('EFI inventory exceeds bound')
        result[str(p.relative_to(mount))] = {'bytes': p.stat().st_size, 'sha256': digest(p)}
    return result


def read_custom_state(policy,files,proof,kernel,root_uuid):
    if policy=='current-kernel-one-shot':
        return current_custom_cfg_state(files['cfg'],files['defaults'],proof['selector'],kernel,root_uuid)
    return custom_cfg_state(files['cfg'],files['defaults'],proof['selector'])


def inspect_host(target, policy=None):
    policy = policy or ('current-kernel-one-shot' if target=='indite' else 'normal-default')
    if policy not in ('normal-default','current-kernel-one-shot'): raise ValueError('unknown return policy')
    hostname = cmd(['hostname'])
    if hostname != target or Path('/sys/class/dmi/id/product_name').read_text().strip() != 'MacPro6,1':
        raise ValueError('unexpected Mac identity')
    raw = cmd(['efibootmgr', '-v'])
    def field(name):
        match = re.search('^'+name+r': (.+)$', raw, re.M)
        return match.group(1) if match else None
    if field('BootNext'): raise ValueError('existing BootNext')
    if field('BootCurrent') != '0000' or not field('BootOrder') or field('BootOrder').split(',')[0] != field('BootCurrent'):
        raise ValueError('current Linux boot entry is not the normal first boot')
    grub_env_text = cmd(['grub-editenv', '/boot/grub/grubenv', 'list'])
    grub_env = dict(line.split('=', 1) for line in grub_env_text.splitlines() if '=' in line)
    if grub_env.get('next_entry') or grub_env.get('recordfail', '0') not in ('', '0'):
        raise ValueError('pending GRUB selection or recordfail')
    cfg_bytes = Path('/boot/grub/grub.cfg').read_bytes(); defaults_bytes = Path('/etc/default/grub').read_bytes()
    cfg = cfg_bytes.decode(); defaults = defaults_bytes.decode()
    kernel = cmd(['uname', '-r']); root_uuid = cmd(['findmnt', '-nro', 'UUID', '/'])
    if not root_uuid: raise ValueError('missing root UUID')
    audit_includes(cfg)
    proof = current_entry(cfg, kernel, root_uuid) if policy=='current-kernel-one-shot' else default_entry(defaults, cfg, grub_env, kernel, root_uuid)
    custom = read_custom_state(policy, {'cfg':hashlib.sha256(cfg.encode()).hexdigest(),'defaults':hashlib.sha256(defaults.encode()).hexdigest()}, proof, kernel, root_uuid)
    blocks = json.loads(cmd(['lsblk', '--json', '--bytes', '--tree', '-o',
                             'PATH,TYPE,SIZE,SERIAL,TRAN,PTTYPE,PTUUID,PARTUUID,FSTYPE,UUID,MOUNTPOINTS']))['blockdevices']
    serial = 'S1FVNYAFB00093' if target == 'indite' else 'C7D74F85'
    disks = [d for d in blocks if d.get('serial') == serial and d.get('type') == 'disk']
    if len(disks) != 1: raise ValueError('expected disk identity not found uniquely')
    disk = disks[0]
    if disk.get('pttype') != 'gpt' or not disk.get('ptuuid'): raise ValueError('unexpected GPT identity')
    if target == 'enlight' and (disk.get('tran') != 'usb' or disk.get('size') != 1007681536 or disk['ptuuid'].lower() != 'bbb180e3-18d4-462c-a24d-8fc28e61539e'):
        raise ValueError('unexpected Enlight USB')
    partuuid = '1e1e7c2f-694f-4e19-9ee6-ed5359c6ac8c' if target == 'indite' else '5f27871e-100a-42f7-8ed4-6dd840fb4073'
    fat = '7236-3D95' if target == 'indite' else '9B6E-A892'
    parts = [p for p in disk.get('children', []) if (p.get('partuuid') or '').lower() == partuuid]
    if len(parts) != 1 or parts[0].get('type') != 'part' or parts[0].get('fstype') != 'vfat' or parts[0].get('uuid') != fat:
        raise ValueError('unexpected EFI partition')
    part = parts[0]; mounts = [x for x in (part.get('mountpoints') or []) if x]
    if target == 'indite':
        mount = cmd(['findmnt', '-nro', 'SOURCE,FSTYPE,TARGET', '/boot/efi']).split()
        if mount != [part['path'], 'vfat', '/boot/efi'] or mounts != ['/boot/efi']:
            raise ValueError('EFI mount differs from expected partition')
    elif mounts: raise ValueError('Enlight USB mounted by another caller')
    grub = Path('/boot/grub/grubenv')
    if grub.is_symlink() or not grub.is_file() or grub.stat().st_size > 65536: raise ValueError('unsafe GRUB environment')
    return {'return_policy':policy, 'hostname': hostname, 'boot_id': Path('/proc/sys/kernel/random/boot_id').read_text().strip(),
            'kernel': kernel, 'root_uuid': root_uuid, 'efibootmgr': raw, 'boot_order': field('BootOrder'),
            'grub_env': grub_env, 'grub_env_base64': base64.b64encode(grub.read_bytes()).decode(),
            'grub_custom_cfg': custom,
            'grub_file_snapshots': {'cfg':base64.b64encode(cfg_bytes).decode(),'defaults':base64.b64encode(defaults_bytes).decode()},
            'grub_files': {'defaults': hashlib.sha256(defaults.encode()).hexdigest(), 'cfg': hashlib.sha256(cfg.encode()).hexdigest()},
            'linux_entry': proof, 'disk': {k:disk.get(k) for k in ('path','serial','ptuuid','size','tran')},
            'esp': {k:part.get(k) for k in ('path','partuuid','uuid','size')}, 'mounts': mounts}


def volume(target, info, token):
    if target == 'indite': return Path('/boot/efi'), False
    mount = Path('/run')/('dross-mac-'+token); mount.mkdir(mode=0o700)
    try: cmd(['mount', '-t', 'vfat', '-o', 'rw,nosuid,nodev,noexec,umask=077', info['esp']['path'], str(mount)])
    except BaseException:
        mount.rmdir(); raise
    return mount, True


def finish_volume(mount, owned):
    cmd(['sync', '-f', str(mount)])
    if owned: cmd(['umount', str(mount)]); mount.rmdir()


def take_snapshot(config):
    info = inspect_host(config['target'], config.get('return_policy'))
    mount, owned = volume(config['target'], info, config['token'])
    try:
        files = file_inventory(mount)
        trace = mount/'DROSS-BOOT.LOG'
        trace_bytes = trace.read_bytes() if trace.exists() else None
        if trace_bytes is not None and len(trace_bytes) > 32768: raise ValueError('trace too large')
        stats = os.statvfs(mount)
        if stats.f_bavail*stats.f_frsize < config['size']+(16 << 20): raise ValueError('insufficient EFI space')
        return {**info, 'esp_files': files, 'trace_base64': base64.b64encode(trace_bytes).decode() if trace_bytes is not None else None}
    finally: finish_volume(mount, owned)


def stage(config):
    before = config['before']; current = inspect_host(config['target'], config.get('return_policy'))
    if current != {k: before[k] for k in current}: raise ValueError('host changed since baseline')
    if re.search(r'^Boot'+config['entry'], current['efibootmgr'], re.M): raise ValueError('EFI slot exists')
    mount, owned = volume(config['target'], current, config['token'])
    try:
        if file_inventory(mount) != before['esp_files']: raise ValueError('EFI volume changed')
        folder = mount/'EFI'/('dross-run-'+config['token']); folder.mkdir(mode=0o700)
        (folder/'owner').write_text(config['token'])
        image = folder/'BOOTX64.EFI'
        with image.open('xb') as stream:
            shutil.copyfileobj(sys.stdin.buffer, stream, length=4 << 20)
            # Match the proven R5 copy path: drain image writes before the
            # separately bounded volume sync (shared-run-physical-20261108).
            stream.flush(); os.fsync(stream.fileno())
        if image.stat().st_size != config['size'] or digest(image) != config['sha256']:
            raise ValueError('image hash mismatch')
    finally: finish_volume(mount, owned)
    current = inspect_host(config['target'], config.get('return_policy'))
    if current != {k: before[k] for k in current}: raise ValueError('host changed during staging')
    loader = '\\EFI\\dross-run-'+config['token']+'\\BOOTX64.EFI'
    parent = current['disk']['path']; part = current['esp']['path']
    partnumber = cmd(['lsblk', '-nro', 'PARTN', part])
    if not partnumber.isdigit(): raise ValueError('invalid EFI partition number')
    cmd(['efibootmgr','--create-only','--bootnum',config['entry'],'--disk',parent,'--part',partnumber,
         '--label','Dross '+config['token'],'--loader',loader])
    raw = cmd(['efibootmgr','-v'])
    match = re.search(r'^Boot'+config['entry']+r'[^\n]*', raw, re.M)
    if not match or ('Dross '+config['token']) not in match.group() or loader not in match.group(): raise ValueError('owned entry mismatch')
    order = re.search(r'^BootOrder: (.+)$', raw, re.M)
    if not order or order.group(1) != before['boot_order']: raise ValueError('BootOrder changed')
    if before['return_policy']=='current-kernel-one-shot': cmd(['grub-reboot', before['linux_entry']['selector']])
    cmd(['efibootmgr','--bootnext',config['entry']])
    selected = cmd(['efibootmgr','-v'])
    if not re.search(r'^BootNext: '+config['entry']+r'$', selected, re.M): raise ValueError('BootNext was not selected')
    if not re.search(r'^BootOrder: '+re.escape(before['boot_order'])+r'$', selected, re.M): raise ValueError('BootOrder changed')
    if before['return_policy']=='current-kernel-one-shot':
        env = cmd(['grub-editenv','/boot/grub/grubenv','list'])
        if 'next_entry='+before['linux_entry']['selector'] not in env.splitlines(): raise ValueError('GRUB selection missing')
    return {'selected': selected}


def restore(config):
    before = config['before']; raw = cmd(['efibootmgr','-v']); entry = config['entry']
    next_match = re.search(r'^BootNext: (\S+)$', raw, re.M); next_value = next_match.group(1) if next_match else None
    if next_value and next_value != entry: raise ValueError('foreign BootNext')
    entry_match = re.search(r'^Boot'+entry+r'[^\n]*', raw, re.M)
    loader = '\\EFI\\dross-run-'+config['token']+'\\BOOTX64.EFI'
    if entry_match and (('Dross '+config['token']) not in entry_match.group() or loader not in entry_match.group()):
        raise ValueError('foreign EFI entry')
    if next_value: cmd(['efibootmgr','--delete-bootnext'])
    if entry_match: cmd(['efibootmgr','--bootnum',entry,'--delete-bootnum'])
    if cmd(['efibootmgr','-v']) != before['efibootmgr']: raise ValueError('unrelated EFI settings changed')
    if cmd(['hostname']) != before['hostname'] or cmd(['uname','-r']) != before['kernel'] or cmd(['findmnt','-nro','UUID','/']) != before['root_uuid']:
        raise ValueError('host or Linux identity changed')
    files = {'defaults': digest('/etc/default/grub'), 'cfg': digest('/boot/grub/grub.cfg')}
    if files != before['grub_files']: raise ValueError('GRUB configuration changed')
    if read_custom_state(before['return_policy'],files,before['linux_entry'],before['kernel'],before['root_uuid']) != before['grub_custom_cfg']:
        raise ValueError('GRUB custom configuration changed')
    # Permit only this controller's GRUB next_entry, or its normal consumption.
    env_text = cmd(['grub-editenv','/boot/grub/grubenv','list'])
    env = dict(line.split('=',1) for line in env_text.splitlines() if '=' in line)
    original = before['grub_env']; stripped = {k:v for k,v in env.items() if k != 'next_entry'}
    if stripped != {k:v for k,v in original.items() if k != 'next_entry'} or env.get('next_entry','') not in ('', before['linux_entry']['selector']):
        raise ValueError('unrelated GRUB environment changed')
    grub = Path('/boot/grub/grubenv')
    if grub.is_symlink() or not grub.is_file(): raise ValueError('unsafe GRUB environment')
    prior = base64.b64decode(before['grub_env_base64'])
    if grub.read_bytes() != prior:
        with grub.open('r+b') as stream:
            stream.seek(0); stream.write(prior); stream.truncate(); stream.flush(); os.fsync(stream.fileno())
        if grub.read_bytes() != prior: raise ValueError('GRUB restore failed')
    current = inspect_host(config['target'], config.get('return_policy'))
    for key in ('return_policy','hostname','kernel','root_uuid','boot_order','efibootmgr','grub_env','grub_env_base64','grub_files','grub_file_snapshots','grub_custom_cfg','linux_entry','disk','esp','mounts'):
        if current[key] != before[key]: raise ValueError('host baseline differs: '+key)
    mount, owned = volume(config['target'], current, config['token'])
    try:
        folder = mount/'EFI'/('dross-run-'+config['token'])
        if folder.exists():
            if folder.is_symlink() or not folder.is_dir(): raise ValueError('unsafe owned directory')
            owner = folder/'owner'
            if owner.is_symlink() or not owner.is_file() or owner.read_text() != config['token']: raise ValueError('wrong owner')
            if set(p.name for p in folder.iterdir()) - {'owner','BOOTX64.EFI'}: raise ValueError('unexpected owned file')
            image = folder/'BOOTX64.EFI'
            if image.is_symlink(): raise ValueError('unsafe owned image')
            image.unlink(missing_ok=True); owner.unlink(); folder.rmdir()
        trace = mount/'DROSS-BOOT.LOG'
        if trace.is_symlink() or (trace.exists() and not trace.is_file()): raise ValueError('unsafe trace')
        # What the run's loader wrote, kept before the baseline's trace goes back.
        run_trace = base64.b64encode(trace.read_bytes()[:32768]).decode() if trace.exists() else None
        if before['trace_base64'] is None: trace.unlink(missing_ok=True)
        else: trace.write_bytes(base64.b64decode(before['trace_base64']))
        if file_inventory(mount) != before['esp_files']: raise ValueError('EFI files differ from baseline')
    finally: finish_volume(mount, owned)
    return {'restored': True, 'boot_id': current['boot_id'], 'efi_settings': current['efibootmgr'], 'grub_restored': True, 'files_restored': True,
            'run_trace_base64': run_trace}


# Indite's Oscar disk, which a disk-root image boots from: a run's files go in DISK_FOLDER on it, and nothing else changes.
OSCAR = {'ptuuid': '80861a7e-82c3-4262-97bc-d99abaafc51b', 'partuuid': '3407a451-67ec-40b2-8558-ba5bee87b265',
         'uuid': 'ae4d7674-36e6-44ff-ae43-a815af3a9299', 'label': 'oscar', 'fstype': 'ext4'}
DISK_FOLDER = 'dross-run'
DISK_LIMIT = 2 << 30


def oscar_partition(target):
    if target != 'indite': raise ValueError('no Oscar disk on '+target)
    blocks = json.loads(cmd(['lsblk', '--json', '--bytes', '--tree', '-o', 'PATH,TYPE,PTUUID,PARTUUID,FSTYPE,UUID,LABEL,MOUNTPOINTS']))['blockdevices']
    parts = [p for d in blocks for p in d.get('children', []) if (p.get('partuuid') or '').lower() == OSCAR['partuuid']]
    if len(parts) != 1: raise ValueError('Oscar partition not found uniquely')
    part = parts[0]
    if (part.get('ptuuid') or '').lower() != OSCAR['ptuuid'] or part.get('uuid') != OSCAR['uuid'] or part.get('label') != OSCAR['label'] or part.get('fstype') != OSCAR['fstype']:
        raise ValueError('unexpected Oscar partition identity')
    if [x for x in (part.get('mountpoints') or []) if x]: raise ValueError('Oscar partition mounted by another caller')
    return part['path']


def oscar_mount(target, token):
    path = oscar_partition(target)
    mount = Path('/run')/('dross-oscar-'+token); mount.mkdir(mode=0o700)
    try: cmd(['mount', '-t', 'ext4', '-o', 'nosuid,nodev', path, str(mount)])
    except BaseException:
        mount.rmdir(); raise
    return path, mount


def oscar_unmount(mount):
    cmd(['sync', '-f', str(mount)]); cmd(['umount', str(mount)]); mount.rmdir()


def disk_stage(config):
    """The run's files, a flat tar on stdin, in a new DISK_FOLDER marked with the run's token."""
    import tarfile
    path, mount = oscar_mount(config['target'], config['token'])
    try:
        folder = mount/DISK_FOLDER
        if folder.exists() or folder.is_symlink(): raise ValueError(DISK_FOLDER+' already exists on the Oscar disk')
        folder.mkdir(mode=0o755); (folder/'.owner').write_text(config['token'])
        total = 0; files = {}
        with tarfile.open(fileobj=sys.stdin.buffer, mode='r|') as tar:
            for member in tar:
                name = member.name.removeprefix('./')
                if member.isdir() and name in ('', '.'): continue
                if not member.isfile() or not re.fullmatch(r'[A-Za-z0-9][A-Za-z0-9._-]*', name) or name == '.owner':
                    raise ValueError('disk files must be regular files at the top level: '+member.name)
                total += member.size
                if total > DISK_LIMIT: raise ValueError('disk files exceed bound')
                source = tar.extractfile(member); dest = folder/name
                with dest.open('xb') as stream:
                    shutil.copyfileobj(source, stream, length=4 << 20); stream.flush(); os.fsync(stream.fileno())
                dest.chmod(0o755); files[name] = {'bytes': dest.stat().st_size, 'sha256': digest(dest)}
        if config['disk_sha256'] != files_digest(files): raise ValueError('disk files differ from the prepared archive')
    finally: oscar_unmount(mount)
    return {'disk_files': files, 'partition': path}


def files_digest(files):
    return hashlib.sha256(json.dumps(files, sort_keys=True).encode()).hexdigest()


def disk_restore(config):
    """Removes this run's DISK_FOLDER, then checks the filesystem without changing it."""
    path, mount = oscar_mount(config['target'], config['token'])
    try:
        folder = mount/DISK_FOLDER
        if folder.exists() or folder.is_symlink():
            owner = folder/'.owner'
            if folder.is_symlink() or not folder.is_dir() or owner.is_symlink() or not owner.is_file() or owner.read_text() != config['token']:
                raise ValueError(DISK_FOLDER+' on the Oscar disk is not this run\'s')
            for p in folder.iterdir():
                if p.is_symlink() or not p.is_file(): raise ValueError('unexpected entry in '+DISK_FOLDER)
                p.unlink()
            folder.rmdir()
    finally: oscar_unmount(mount)
    check = subprocess.run(['/sbin/e2fsck', '-fn', path], capture_output=True, text=True, timeout=1800)
    if check.returncode: raise ValueError(f'e2fsck -fn exit {check.returncode}: {check.stdout[-2000:]}{check.stderr[-2000:]}')
    return {'disk_restored': True, 'e2fsck_exit': check.returncode, 'e2fsck': check.stdout[-2000:]}


def main():
    action = sys.argv[1]; config = json.loads(sys.argv[2])
    if config['target'] not in ('indite','enlight') or not re.fullmatch('[0-9a-f]{32}', config['token']): raise ValueError('invalid target or owner')
    if action == 'baseline': result = take_snapshot(config)
    elif action == 'stage': result = stage(config)
    elif action == 'restore': result = restore(config)
    elif action == 'disk-stage': result = disk_stage(config)
    elif action == 'disk-restore': result = disk_restore(config)
    else: raise ValueError('unknown operation')
    print(json.dumps(result))

if __name__ == '__main__': main()
