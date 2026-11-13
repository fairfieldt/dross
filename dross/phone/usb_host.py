#!/usr/bin/env python3
"""The Mac's side of the phone's USB network (plan stage 6): wait for the Dross composite device (1209:0003), find
the Ethernet interface macOS makes for its ECM function, and record when it comes up and gets an address. Frames
both ways are checked with ping6 to the phone's IPv6 link-local address, which needs no IPv4 address on either
end; once macOS has given the interface an IPv4 address, `ssh` to the phone's 169.254.64.2 runs one command.

Needs no administrator rights and changes no settings: macOS adds a DHCP service for a new adapter by itself and,
with no DHCP server on the link, gives it a self-assigned 169.254.x.y address after a delay this measures. Run it
before the boot, beside usb_console.py:

    python3 dross/phone/usb_host.py --key target/IMAGE/phone-client --out results/.../usb/network-N.json

Exit status: 0 if ssh ran, 1 if frames moved but ssh didn't, 2 if the device or its interface never appeared, 3 if
no frame came back. Only the Dross device and its interface are recorded.
"""
import argparse
import json
import plistlib
import re
import subprocess
import sys
import threading
import time
from pathlib import Path

VENDOR = 0x1209
PRODUCT = 0x0003
PHONE_IP = '169.254.64.2'
# EUI-64 of the phone's 02:64:72:6f:73:73 (descriptors.rs DEVICE_MAC), as netd forms its link-local address.
PHONE_IP6 = 'fe80::64:72ff:fe6f:7373'
HOST_MAC = '06:64:72:6f:73:73'
KEPT = ['idVendor', 'idProduct', 'Device Speed', 'locationID', 'USB Product Name', 'USB Serial Number']


def ioreg():
    out = subprocess.run(['ioreg', '-a', '-r', '-c', 'IOUSBHostDevice', '-l'], capture_output=True, timeout=10, check=True)
    return plistlib.loads(out.stdout) if out.stdout.strip() else []


def bsd_names(entry):
    """Every network interface name below an IORegistry entry."""
    found = []
    if isinstance(entry, dict):
        name = entry.get('BSD Name')
        if isinstance(name, str) and name.startswith('en'):
            found.append(name)
        for child in entry.get('IORegistryEntryChildren', []):
            found.extend(bsd_names(child))
    return found


def find(devices):
    for device in devices:
        if device.get('idVendor') == VENDOR and device.get('idProduct') == PRODUCT:
            kept = {k: device[k] for k in KEPT if k in device and isinstance(device[k], (int, str))}
            return kept, bsd_names(device)
    return None


def run(command, timeout):
    """(exit status, output); a command that times out or can't start is status None."""
    try:
        result = subprocess.run(command, capture_output=True, text=True, timeout=timeout)
        return result.returncode, result.stdout + result.stderr
    except (subprocess.TimeoutExpired, OSError) as error:
        return None, str(error)


def interface_state(text):
    """From `ifconfig NAME`: whether it is active, its IPv4 address, its MAC."""
    inet = re.search(r'\binet (\d+\.\d+\.\d+\.\d+)', text)
    ether = re.search(r'\bether ([0-9a-f:]{17})', text)
    return {'active': 'status: active' in text, 'inet': inet.group(1) if inet else None,
            'ether': ether.group(1) if ether else None}


def counters(text, name):
    """Ipkts and Opkts of `netstat -I NAME -b`'s link row."""
    for line in text.splitlines():
        fields = line.split()
        # Name Mtu <Link#N> [Address] Ipkts Ierrs Ibytes Opkts Oerrs Obytes Coll: the address can be empty.
        if fields and fields[0] == name and len(fields) >= 10 and fields[2].startswith('<Link'):
            return {'in_packets': int(fields[-7]), 'in_bytes': int(fields[-5]), 'out_packets': int(fields[-4]),
                    'out_bytes': int(fields[-2])}
    return None


def main(argv=None, lister=ioreg, runner=run, now=time.monotonic, sleep=time.sleep):
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument('--out', type=Path, required=True, help='new JSON record')
    p.add_argument('--key', type=Path, required=True, help="the image's phone-client key")
    p.add_argument('--wait', type=float, default=180, help='seconds to wait for the device')
    p.add_argument('--for', dest='duration', type=float, default=30, help='seconds to keep trying once it appears')
    a = p.parse_args(argv)
    out = a.out.resolve()
    if out.exists():
        p.error(f'{out} exists; give a new name')
    began = now()
    stamp = lambda: round(now() - began, 3)
    record = {'vendor': f'{VENDOR:04x}', 'product': f'{PRODUCT:04x}', 'phone_ip': PHONE_IP, 'phone_ip6': PHONE_IP6,
              'started_unix': time.time(), 'events': []}
    lock = threading.Lock()

    def note(what, **more):
        with lock:
            record['events'].append({'t': stamp(), 'event': what, **more})
        print(f'usb_host: {stamp():7.3f} {what} {more if more else ""}', file=sys.stderr, flush=True)

    def finish(status, reason):
        record.update(status=status, reason=reason, elapsed_s=stamp())
        out.parent.mkdir(parents=True, exist_ok=True)
        out.write_text(json.dumps(record, indent=1) + '\n')
        print(f'usb_host: {reason}', file=sys.stderr)
        return status

    found = None
    while now() - began < a.wait:
        found = find(lister())
        if found:
            break
        sleep(0.1)
    if not found:
        return finish(2, f'no {VENDOR:04x}:{PRODUCT:04x} device within {a.wait:g} s')
    record['device'] = found[0]
    note('device')
    seen = now()
    name = None
    while now() - seen < a.duration:
        found = find(lister())
        if found is None:
            return finish(2, 'the device left before macOS made its interface')
        if found[1]:
            name = found[1][0]
            break
        sleep(0.1)
    if not name:
        return finish(2, 'macOS made no Ethernet interface for the device')
    record['interface'] = name
    note('interface', name=name)

    results = {'ping6': None, 'ssh': None}
    first = {'active': None, 'inet': None}
    traffic = {'first': None, 'last': None}
    gone = threading.Event()
    own = set()  # the Mac's own link-local addresses on the interface, which answer all-nodes too

    def ping6():
        # Frames both ways with no IPv4 at all: the phone answers on its MAC-derived link-local address.
        # If netd's address isn't the EUI-64 one, all-nodes still finds it: any reply from an address that isn't ours.
        tries = 0
        while not gone.is_set() and now() - seen < a.duration:
            target = PHONE_IP6 if tries % 2 == 0 else 'ff02::1'
            tries += 1
            status, text = runner(['ping6', '-c', '2', f'{target}%{name}'], 5)
            others = set(re.findall(r'bytes from (fe80::[0-9a-f:]+)', text)) - own
            if status == 0 and (target == PHONE_IP6 or others):
                results['ping6'] = text
                note('ping6 replied', target=target, phone=sorted(others) or [PHONE_IP6])
                return
            sleep(0.3)

    def ssh(source):
        command = ['ssh', '-F', '/dev/null', '-o', 'BatchMode=yes', '-o', 'IdentitiesOnly=yes', '-o', 'IdentityAgent=none',
                   '-o', 'StrictHostKeyChecking=no', '-o', 'UserKnownHostsFile=/dev/null', '-o', 'ConnectTimeout=2',
                   '-o', 'LogLevel=ERROR', '-b', source, '-i', str(a.key), f'root@{PHONE_IP}',
                   'uname -a; id -u; cat /proc/uptime 2>/dev/null; echo ssh-ok']
        while not gone.is_set() and now() - seen < a.duration:
            status, text = runner(command, 8)
            if status == 0 and 'ssh-ok' in text:
                results['ssh'] = text
                note('ssh ran', output=text.strip()[:400])
                return
            note('ssh try', status=status, output=text.strip()[-200:])
            sleep(0.5)

    workers = [threading.Thread(target=ping6, daemon=True)]
    workers[0].start()
    ssh_started = False
    while now() - seen < a.duration:
        status, text = runner(['ifconfig', name], 5)
        if status != 0:
            note('interface gone')
            break
        state = interface_state(text)
        own.update(re.findall(r'inet6 (fe80::[0-9a-f:]+)%', text))
        record['ether'] = state['ether']
        if state['active'] and first['active'] is None:
            first['active'] = stamp()
            note('link active')
        if state['inet'] and first['inet'] is None:
            first['inet'] = stamp()
            record['host_ip'] = state['inet']
            note('IPv4 address', inet=state['inet'])
        status, text = runner(['netstat', '-I', name, '-b'], 5)
        snapshot = counters(text, name) if status == 0 else None
        if snapshot:
            traffic['first'] = traffic['first'] or snapshot
            traffic['last'] = snapshot
        if state['inet'] and not ssh_started:
            ssh_started = True
            workers.append(threading.Thread(target=ssh, args=(state['inet'],), daemon=True))
            workers[-1].start()
        if results['ssh'] and results['ping6']:
            break
        sleep(0.1)
    gone.set()
    for worker in workers:
        worker.join(timeout=10)
    record.update(first_active_s=first['active'], first_inet_s=first['inet'], traffic=traffic,
                  ping6=results['ping6'], ssh=results['ssh'], ether_matches=record.get('ether') == HOST_MAC)
    if results['ssh']:
        return finish(0, 'ssh ran on the phone')
    if results['ping6']:
        return finish(1, 'frames both ways (ping6), no ssh' + ('' if first['inet'] else ': macOS gave no IPv4 address in time'))
    return finish(3, 'no reply from the phone')


if __name__ == '__main__':
    sys.exit(main())
