#!/usr/bin/env python3
"""Record a read-only J413 inventory through the hallow controller lease."""
import argparse
import datetime
import json
from pathlib import Path
import shlex
import subprocess

# Only selected hardware properties leave ioreg; serials, NVRAM and the full Apple device tree are not dumped.
REMOTE = r'''
import json, plistlib, re, subprocess

def run(*args):
    p = subprocess.run(args, capture_output=True, check=True)
    return p.stdout

def plist(*args):
    return plistlib.loads(run(*args))

def text(*args):
    return run(*args).decode().strip()

model = text('sysctl', '-n', 'hw.model')
if model != 'Mac14,2':
    raise SystemExit(f'Expected J413 Mac14,2, found {model}')
root = plist('diskutil', 'info', '-plist', '/')
container = root['APFSContainerReference']
store = root['APFSPhysicalStores'][0]['APFSPhysicalStore']
data = plist('diskutil', 'info', '-plist', '/System/Volumes/Data')
backup = text('tmutil', 'status')
usb = []

def walk(node):
    product = node.get('USB Product Name')
    if product:
        usb.append({key: node.get(prop) for key, prop in (
            ('product', 'USB Product Name'), ('vendor', 'USB Vendor Name'),
            ('vendor_id', 'idVendor'), ('product_id', 'idProduct'),
            ('configuration', 'kUSBCurrentConfiguration'), ('speed', 'Device Speed'))})
    for child in node.get('IORegistryEntryChildren', []):
        walk(child)

tree = plist('ioreg', '-a', '-l', '-p', 'IOUSB')
for node in ([tree] if isinstance(tree, dict) else tree):
    walk(node)
print(json.dumps({
    'hostname': text('hostname'), 'model': model,
    'memory_bytes': int(text('sysctl', '-n', 'hw.memsize')),
    'macos': text('sw_vers'),
    'root': {key: root.get(key) for key in ('DeviceIdentifier', 'APFSContainerReference', 'APFSPhysicalStores')},
    'disks': plist('diskutil', 'list', '-plist', 'physical'),
    'apfs': plist('diskutil', 'apfs', 'list', '-plist', container),
    'resize_limits': plist('diskutil', 'apfs', 'resizeContainer', store, 'limits', '-plist'),
    'data_snapshots': plist('diskutil', 'apfs', 'listSnapshots', data['DeviceIdentifier'], '-plist'),
    'backup_running': bool(re.search(r'\bRunning\s*=\s*1\s*;', backup)),
    'backup_status': backup, 'usb': usb,
}))
'''


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--host', required=True, help='Verified SSH name of the target Mac')
    parser.add_argument('--ticket', required=True, type=int, help='Granted hallow controller ticket')
    parser.add_argument('--out', required=True, type=Path, help='New JSON file under the primary checkout results/')
    args = parser.parse_args()
    if args.host.startswith('-') or args.ticket < 1:
        parser.error('Provide a host name and a positive ticket number.')
    if args.out.exists():
        parser.error(f'Refusing to replace {args.out}')
    command = ['gpuq', '--on', 'hallow', 'run', str(args.ticket), '--', 'ssh', '-o', 'BatchMode=yes',
               args.host, shlex.join(['python3', '-c', REMOTE])]
    result = subprocess.run(command, capture_output=True, text=True)
    if result.returncode:
        parser.exit(1, result.stderr or f'Inventory exited with status {result.returncode}\n')
    inventory = json.loads(result.stdout)
    inventory['captured_utc'] = datetime.datetime.now(datetime.timezone.utc).isoformat()
    inventory['ssh_host'] = args.host
    args.out.parent.mkdir(parents=True, exist_ok=True)
    args.out.write_text(json.dumps(inventory, indent=2) + '\n')
    print(f'J413 inventory saved: {args.out}')
    print(f'Backup running: {inventory["backup_running"]}')


if __name__ == '__main__':
    main()
