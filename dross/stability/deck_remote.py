"""Deck-side operations, run via sudo python3 -c under the controller lease.

The inventory() and mounts() functions are supplied from deck_inventory.py.
Each action revalidates the removable USB; it never opens the internal disk.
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


def cmd(args):
    r = subprocess.run(args, capture_output=True, text=True, timeout=60)
    if r.returncode:
        raise RuntimeError(f'{args[0]} exited {r.returncode}: {r.stderr}')
    return r.stdout


def digest(path):
    h = hashlib.sha256()
    with path.open('rb') as f:
        while chunk := f.read(4 << 20): h.update(chunk)
    return h.hexdigest()


def check_file(path):
    if path.is_symlink() or not path.is_file():
        raise ValueError('expected regular file: '+str(path))


def inventory_unmounted():
    """Allow only SteamOS's idle automount of the inventory-validated USB data partition."""
    info = inventory()
    if info['esp']['mounts']:
        raise ValueError('removable USB ESP is already mounted')
    targets = info['data']['mounts']
    if not targets:
        return info
    if targets != ['/run/media/deck/DROSSDATA']:
        raise ValueError('unexpected removable USB data mount')
    source = info['data']['path']
    users = subprocess.run(['fuser', '-m', targets[0]], capture_output=True, text=True, timeout=15)
    if users.returncode != 1 or users.stdout.strip() or users.stderr.strip():
        raise ValueError('removable USB data is busy or its users could not be checked')
    cmd(['umount', source])
    after = inventory()
    expected = {**info, 'data': {**info['data'], 'mounts': []}}
    if after != expected:
        raise ValueError('removable USB inventory changed during unmount')
    print('Unmounted idle known USB data at '+targets[0], file=sys.stderr)
    return after


def mount_esp(info, name):
    if info['esp']['mounts'] or info['data']['mounts']:
        raise ValueError('removable USB partitions must be unmounted')
    mount = Path('/run')/('dross-deck-'+name)
    mount.mkdir(mode=0o700)
    try:
        cmd(['mount', '-o', 'rw,nosuid,nodev,noexec', info['esp']['path'], str(mount)])
    except BaseException:
        mount.rmdir()
        raise
    return mount


def unmount_esp(mount):
    cmd(['sync', '-f', str(mount)])
    cmd(['umount', str(mount)])
    mount.rmdir()


def boot_entry(raw, number):
    match = re.search(r'^Boot'+number+r'[^\n]*', raw, re.M)
    return match.group(0) if match else None


def next_boot(raw):
    match = re.search(r'^BootNext: (\S+)$', raw, re.M)
    return match.group(1) if match else None


def firmware_default_dross(raw):
    """Dross entries with a full PciRoot device path, which this firmware boots ahead of SteamOS."""
    return re.findall(r'^Boot([0-9A-Fa-f]{4})\*? +Dross\b[^\t\n]*\t\s*PciRoot\(', raw, re.M)


def dross_insertion(before, after):
    """The baseline BootOrder, if the only change is firmware moving one existing Dross entry into it."""
    def split(raw):
        lines = raw.splitlines(); orders = [l for l in lines if l.startswith('BootOrder: ')]
        return (orders[0][len('BootOrder: '):].split(',') if len(orders) == 1 else None), [l for l in lines if not l.startswith('BootOrder: ')]
    old, rest = split(before); new, rest_after = split(after)
    if old is None or new is None or rest != rest_after or len(new) != len(old)+1: return None
    added = [w for w in new if w not in old]
    if len(added) != 1 or [w for w in new if w != added[0]] != old: return None
    if not re.search(r'^Boot'+re.escape(added[0])+r'\*? +Dross\b', before, re.M): return None
    return ','.join(old)


def baseline(config):
    # A plain reboot would land in that Dross, not SteamOS, so the run could never return
    # (results/deck-bootorder-20261109/). Short HD() entries, like this runner's, are not promoted.
    found = firmware_default_dross(cmd(['efibootmgr', '-v']))
    if found:
        raise ValueError('full-path Dross boot entry '+','.join(found)+' exists; the Deck firmware boots it ahead of '
                         'SteamOS on a plain reboot. Remove it with deck_boot_target.py CONFIG steamos OUT first')
    info = inventory_unmounted()
    if not re.fullmatch(r'[0-9a-f-]{36}', info['boot_id']):
        raise ValueError('invalid boot ID')
    mount = mount_esp(info, config['token'])
    try:
        old = mount/'EFI/DROSS/DROSS.EFI'; check_file(old)
        trace = mount/'DROSS-BOOT.LOG'
        if trace.exists() or trace.is_symlink():
            check_file(trace)
            if trace.stat().st_size > 32 << 10: raise ValueError('trace too large')
            data = base64.b64encode(trace.read_bytes()).decode()
        else: data = None
        available = os.statvfs(mount).f_bavail * os.statvfs(mount).f_frsize
        if available < config['size'] + (16 << 20): raise ValueError('insufficient ESP space')
        return {**info, 'old_efi_sha256': digest(old), 'trace_base64': data, 'free_bytes': available}
    finally: unmount_esp(mount)


def stage(config):
    before = config['before']; info = inventory_unmounted()
    if info != {k: before[k] for k in info}:
        raise ValueError('host inventory changed after baseline')
    number = config['entry']
    if boot_entry(info['efibootmgr'], number): raise ValueError('EFI entry already exists')
    mount = mount_esp(info, config['token'])
    try:
        old = mount/'EFI/DROSS/DROSS.EFI'; check_file(old)
        if digest(old) != before['old_efi_sha256']: raise ValueError('existing EFI changed')
        trace = mount/'DROSS-BOOT.LOG'
        if trace.is_symlink() or (trace.exists() and not trace.is_file()): raise ValueError('unsafe trace')
        data = trace.read_bytes() if trace.exists() else None
        if data != (base64.b64decode(before['trace_base64']) if before['trace_base64'] is not None else None):
            raise ValueError('trace changed since baseline')
        folder = mount/'EFI'/('dross-run-'+config['token'])
        folder.mkdir(mode=0o700)
        (folder/'owner').write_text(config['token'])
        image = folder/'BOOTX64.EFI'
        with image.open('xb') as out:
            shutil.copyfileobj(sys.stdin.buffer, out, length=4 << 20)
        if image.stat().st_size != config['size'] or digest(image) != config['sha256']:
            raise ValueError('staged image hash or size mismatch')
    finally: unmount_esp(mount)
    fresh = inventory()
    if fresh != {k: before[k] for k in fresh}: raise ValueError('host changed during staging')
    disk = info['esp']['path']
    # Derive the parent disk from fresh lsblk, not from a remembered /dev/sdX.
    parent = cmd(['lsblk', '-nro', 'PKNAME', disk]).strip()
    if not re.fullmatch(r'[A-Za-z0-9_.-]+', parent): raise ValueError('invalid disk parent')
    loader = '\\EFI\\dross-run-'+config['token']+'\\BOOTX64.EFI'
    cmd(['efibootmgr', '--create-only', '--bootnum', number, '--disk', '/dev/'+parent,
         '--part', '1', '--label', 'Dross '+config['token'], '--loader', loader])
    raw = cmd(['efibootmgr', '-v'])
    entry = boot_entry(raw, number)
    if not entry or ('Dross '+config['token']) not in entry or loader not in entry:
        raise ValueError('created EFI entry does not match owner')
    if re.search(r'^BootOrder: (.+)$', raw, re.M).group(1) != re.search(r'^BootOrder: (.+)$', before['efibootmgr'], re.M).group(1):
        raise ValueError('BootOrder changed during EFI creation')
    cmd(['efibootmgr', '--bootnext', number])
    raw = cmd(['efibootmgr', '-v'])
    if next_boot(raw) != number: raise ValueError('BootNext was not selected')
    return {'efi_entry': number, 'selected': raw}


# Booting through the dock, the firmware adds network boot options for the dock's USB Ethernet adapter (MAC
# A0-CE-C8-6F-E7-2D), outside BootOrder, and adds them again after any removal. Restore keeps them and tolerates
# exactly these: the firmware's own label and a device path through that MAC to IPv4 or IPv6. Any other difference,
# or such an entry in BootOrder, still keeps the lease.
DOCK_PXE = re.compile(r'^Boot([0-9A-F]{4})\* EFI PXE 0 for (IPv[46]) \(A0-CE-C8-6F-E7-2D\) ?\t'
                      r'PciRoot\([^\t\n]*/MAC\(a0cec86fe72d,[0-9]+\)/(IPv[46])\([^\t\n]*\)[^\t\n/]*$', re.M)


def dock_pxe_added(before, raw):
    """Dock PXE entries the firmware added since `before`: absent from it and from BootOrder."""
    order = re.search(r'^BootOrder: (.+)$', raw, re.M)
    order = order.group(1).split(',') if order else []
    return [m.group(1) for m in DOCK_PXE.finditer(raw) if m.group(2) == m.group(3)
            and not re.search(r'^Boot'+m.group(1)+r'\b', before, re.M) and m.group(1) not in order]


def without_entries(raw, numbers):
    """`raw` without the listed entries' lines and their indented dp/data lines."""
    out, skip = [], False
    for line in raw.splitlines(keepends=True):
        if re.match(r'^Boot[0-9A-F]{4}', line):
            skip = line[4:8] in numbers
        elif not line.startswith(' '):
            skip = False
        if not skip: out.append(line)
    return ''.join(out)


def restore(config):
    before = config['before']; number = config['entry']
    # inventory normally rejects any BootNext; allow the owned entry only.
    raw = cmd(['efibootmgr', '-v'])
    n = next_boot(raw)
    if n and n != number: raise ValueError('unexpected BootNext; retain lease')
    entry = boot_entry(raw, number)
    loader = '\\EFI\\dross-run-'+config['token']+'\\BOOTX64.EFI'
    if entry and (('Dross '+config['token']) not in entry or loader not in entry):
        raise ValueError('EFI entry is not ours; retain lease')
    if n == number: cmd(['efibootmgr', '--delete-bootnext'])
    if entry: cmd(['efibootmgr', '--bootnum', number, '--delete-bootnum'])
    info = inventory_unmounted()
    pxe = dock_pxe_added(before['efibootmgr'], info['efibootmgr'])
    order = dross_insertion(before['efibootmgr'], without_entries(info['efibootmgr'], pxe))
    if order is not None:
        cmd(['efibootmgr', '--bootorder', order])
        info = inventory_unmounted()
    if without_entries(info['efibootmgr'], pxe) != before['efibootmgr']:
        raise ValueError('unrelated EFI settings differ; retain lease')
    for key in ('hostname', 'usb_serial', 'usb_ptuuid'):
        if info[key] != before[key]: raise ValueError('host identity changed')
    mount = mount_esp(info, config['token'])
    try:
        old = mount/'EFI/DROSS/DROSS.EFI'; check_file(old)
        if digest(old) != before['old_efi_sha256']: raise ValueError('original EFI changed')
        folder = mount/'EFI'/('dross-run-'+config['token'])
        if folder.exists():
            if folder.is_symlink() or not folder.is_dir(): raise ValueError('unsafe owned folder')
            owner = folder/'owner'; check_file(owner)
            if owner.read_text() != config['token']: raise ValueError('wrong owner')
            if set(p.name for p in folder.iterdir()) - {'owner', 'BOOTX64.EFI'}:
                raise ValueError('unexpected owned directory contents')
            image = folder/'BOOTX64.EFI'
            if image.exists() or image.is_symlink():
                check_file(image); image.unlink()
            owner.unlink(); folder.rmdir()
        trace = mount/'DROSS-BOOT.LOG'
        if trace.is_symlink() or (trace.exists() and not trace.is_file()): raise ValueError('unsafe trace')
        # What the run's loader wrote, kept before the baseline's trace goes back.
        run_trace = base64.b64encode(trace.read_bytes()[:32768]).decode() if trace.exists() else None
        if before['trace_base64'] is None:
            trace.unlink(missing_ok=True)
        else:
            trace.write_bytes(base64.b64decode(before['trace_base64']))
            if base64.b64encode(trace.read_bytes()).decode() != before['trace_base64']: raise ValueError('trace restore failed')
        if digest(old) != before['old_efi_sha256']: raise ValueError('original EFI changed during cleanup')
    finally: unmount_esp(mount)
    final = inventory()
    if (without_entries(final['efibootmgr'], dock_pxe_added(before['efibootmgr'], final['efibootmgr']))
            != before['efibootmgr'] or final['esp']['mounts'] or final['data']['mounts']):
        raise ValueError('final boot or mount state differs')
    return {'restored': True, 'boot_id': final['boot_id'], 'efi_settings': final['efibootmgr'],
            'original_efi_sha256': before['old_efi_sha256'], 'trace_restored': True,
            'run_trace_base64': run_trace, 'dock_pxe_kept': pxe}


def main():
    action = sys.argv[1]; config = json.loads(sys.argv[2])
    if not re.fullmatch('[0-9a-f]{32}', config['token']): raise ValueError('invalid ownership token')
    if action == 'baseline': result = baseline(config)
    elif action == 'stage': result = stage(config)
    elif action == 'restore': result = restore(config)
    else: raise ValueError('unknown action')
    print(json.dumps(result))


if __name__ == '__main__': main()
