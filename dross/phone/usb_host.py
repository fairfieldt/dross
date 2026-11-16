#!/usr/bin/env python3
"""The Mac's side of the phone's USB network: wait for the Dross composite device (1209:0003), find the Ethernet
interface macOS makes for its ECM function, ping6 the phone's IPv6 link-local address (frames both ways with no IPv4
on either end), then, as soon as it answers, hold one `ssh -6` session to that address for --hold seconds, running
a command every few seconds. The phone's tcp6-relay joins it to Dropbear. It also records when macOS gives the
interface an IPv4 address, which nothing waits for.

Needs no administrator rights and changes no settings. Run it before the boot, beside usb_console.py:

    python3 dross/phone/usb_host.py --key ~/.config/dross/oneplus-6t/phone-client --out results/.../usb/network-N.json

The key is the one the Mac keeps for that phone (~/.config/dross/oneplus-6 for the 6), or a loopback check image's
own (its --out/phone-client).

With --shell (a dev session image) it prints the ssh command and opens an interactive shell on the phone instead of
the scripted session; the shell ends when you leave it or when the phone's session ends.

When the device leaves the bus and comes back within --rejoin seconds (dwc3d restarted on the running phone: a stop,
a crash or a shipped build), it finds the interface again, perhaps under another name, and carries on: the session
is tried again until one runs to its end. Each return is recorded as a rejoin.

Exit status: 0 if the session ran to its end, 1 if frames moved but the session didn't, 2 if the device or its
interface never appeared, 3 if no frame came back. Only the Dross device and its interface are recorded.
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
KEPT = ['idVendor', 'idProduct', 'Device Speed', 'locationID', 'USB Product Name', 'USB Serial Number']
# The address pair every image before per-phone addresses used (descriptors.rs DEVICE_MAC 02:64:72:6f:73:73).
FIXED_PHONE_IP6 = 'fe80::64:72ff:fe6f:7373'


def link_local(mac):
    """The IPv6 link-local address netd forms from a MAC (EUI-64, the universal/local bit flipped)."""
    b = [int(part, 16) for part in mac.split(':')]
    words = [(b[0] ^ 0x02) << 8 | b[1], b[2] << 8 | 0xff, 0xfe << 8 | b[3], b[4] << 8 | b[5]]
    return 'fe80::' + ':'.join(f'{w:x}' for w in words)


def phone_mac(serial):
    """The phone's own MAC as dwc3d derives it from its serial number (descriptors.rs `Macs::from_serial`): 02 and the
    first five bytes of the serial's FNV-1a hash. None for a serial a USB descriptor can't carry."""
    if not serial or not 1 <= len(serial) <= 32 or not serial.isascii() or not serial.isalnum():
        return None
    h = 0xcbf29ce484222325
    for byte in serial.encode():
        h = ((h ^ byte) * 0x100000001b3) & (2 ** 64 - 1)
    return '02:' + ':'.join(f'{b:02x}' for b in h.to_bytes(8, 'big')[:5])


def phone_ip6(serial):
    """The link-local address of the phone with this USB serial string, or None."""
    mac = phone_mac(serial)
    return link_local(mac) if mac else None


def phone_address(name, serial=None, runner=None):
    """The phone's link-local address behind interface `name`: its own one, derived from its serial number, or the
    fixed one an older image uses, whichever answers a ping. macOS does not take the host MAC the phone offers (the
    interface reads 02:00:00:00:00:00), so the address can't come from the interface. None if neither answers."""
    candidates = [address for address in [phone_ip6(serial), FIXED_PHONE_IP6] if address]
    for address in candidates:
        status, _ = (runner or run)(['ping6', '-c', '1', '-i', '0.2', f'{address}%{name}'], 3)
        if status == 0:
            return address
    return None


def ioreg():
    out = subprocess.run(['ioreg', '-a', '-r', '-c', 'IOUSBHostDevice', '-l'], capture_output=True, timeout=10, check=True)
    return plistlib.loads(out.stdout) if out.stdout.strip() else []


def listing(lister):
    """The USB devices, or None when ioreg failed this time: it can exit 1 while a device is enumerating (a 6T boot lost
    its whole console log to that), so a failure is one more look, not the end."""
    try:
        return lister()
    except (subprocess.CalledProcessError, subprocess.TimeoutExpired, plistlib.InvalidFileException, ValueError, OSError):
        return None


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


def find(devices, serial=None):
    """(kept properties, interface names) of the first Dross device, or None. With `serial`, only the phone whose USB
    serial string is that: with two phones attached both answer at the same link-local address."""
    for device in devices:
        if device.get('idVendor') == VENDOR and device.get('idProduct') == PRODUCT \
                and (serial is None or device.get('USB Serial Number') == serial):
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


def ssh_command(key, target, name, *extra):
    """ssh to the phone's link-local address on interface `name`, with only this image's key and no saved host keys
    (each image has a fresh host key)."""
    return ['ssh', '-6', '-F', '/dev/null', '-o', 'IdentitiesOnly=yes', '-o', 'IdentityAgent=none',
            '-o', 'StrictHostKeyChecking=no', '-o', 'UserKnownHostsFile=/dev/null', '-o', 'ConnectTimeout=3',
            '-o', 'ServerAliveInterval=5', '-o', 'ServerAliveCountMax=3', '-o', 'LogLevel=ERROR',
            '-i', str(key), *extra, f'root@{target}%{name}']


def main(argv=None, lister=ioreg, runner=run, now=time.monotonic, sleep=time.sleep, shell=subprocess.call):
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument('--out', type=Path, required=True, help='new JSON record')
    p.add_argument('--key', type=Path, required=True, help="root's key: ~/.config/dross/oneplus-6{,t}/phone-client, or a check image's own")
    p.add_argument('--wait', type=float, default=180, help='seconds to wait for the device')
    p.add_argument('--hold', type=float, default=60, help='seconds to keep the ssh session open')
    p.add_argument('--every', type=float, default=5, help='seconds between commands in the session')
    p.add_argument('--shell', action='store_true', help='open an interactive shell on the phone instead')
    p.add_argument('--serial', help="only the phone with this USB serial string, as adb and fastboot show it. With two "
                   "phones attached, name one")
    p.add_argument('--for', dest='duration', type=float, help='seconds to keep trying once it appears (default hold + 60)')
    p.add_argument('--rejoin', type=float, default=60, help='seconds to wait for a device that left the bus to come back '
                   '(a restarted dwc3d); 0 ends at the first departure')
    a = p.parse_args(argv)
    if a.duration is None:
        a.duration = a.hold + 60
    out = a.out.resolve()
    if out.exists():
        p.error(f'{out} exists; give a new name')
    began = now()
    stamp = lambda: round(now() - began, 3)
    record = {'vendor': f'{VENDOR:04x}', 'product': f'{PRODUCT:04x}', 'phone_ip': PHONE_IP,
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
    def look():
        devices = listing(lister)
        if devices is None:
            record['ioreg_failures'] = record.get('ioreg_failures', 0) + 1
        return devices

    while now() - began < a.wait:
        devices = look()
        found = find(devices, a.serial) if devices is not None else None
        if found:
            break
        sleep(0.1)
    if not found:
        return finish(2, f'no {VENDOR:04x}:{PRODUCT:04x} device within {a.wait:g} s')
    record['device'] = found[0]
    note('device')
    seen = now()

    def interface(until):
        """The device's Ethernet interface once macOS has made it; None if the device left first or `until` passed."""
        while now() < until:
            devices = look()
            if devices is None:
                sleep(0.1)
                continue
            found = find(devices, a.serial)
            if found is None:
                return None
            if found[1]:
                return found[1][0]
            sleep(0.1)
        return None

    name = interface(seen + a.duration)
    if not name:
        return finish(2, 'the device left before macOS made its interface' if find(look() or [], a.serial) is None
                      else 'macOS made no Ethernet interface for the device')
    record['interface'] = name
    note('interface', name=name)
    # The interface as it is now and how long to keep at it, which a rejoin renews; the workers read both each try.
    link = {'name': name, 'until': seen + a.duration}

    def rejoin():
        """Waits up to --rejoin for the device to come back with an interface. Its name, or None."""
        gone_at = now()
        while now() - gone_at < a.rejoin:
            devices = look()
            found = find(devices, a.serial) if devices is not None else None
            if found:
                name = interface(gone_at + a.rejoin)
                if name:
                    return name
            sleep(0.2)
        return None

    results = {'ping6': None, 'ssh': None, 'ssh_partial': None, 'phone': None}
    session = []
    first = {'active': None, 'inet': None}
    traffic = {'first': None, 'last': None}
    gone = threading.Event()
    own = set()  # the Mac's own link-local addresses on the interface, which answer all-nodes too

    def ping6():
        # Frames both ways with no IPv4 at all: the phone answers on its MAC-derived link-local address.
        # If netd's address isn't the EUI-64 one, all-nodes still finds it: any reply from an address that isn't ours.
        tries = 0
        while not gone.is_set() and now() < link['until']:
            # The phone's address follows from the interface's MAC; if that can't be read yet, all-nodes finds it.
            expected = phone_address(link['name'], (record.get('device') or {}).get('USB Serial Number') or a.serial, runner)
            if expected:
                record['phone_ip6'] = expected
            target = expected if tries % 2 == 0 and expected else 'ff02::1'
            tries += 1
            status, text = runner(['ping6', '-c', '2', f'{target}%{link["name"]}'], 5)
            others = set(re.findall(r'bytes from (fe80::[0-9a-f:]+)', text)) - own
            if status == 0 and (target == expected or others):
                results['ping6'] = text
                phone = expected if target == expected else sorted(others)[0]
                note('ping6 replied', target=target, phone=phone)
                results['phone'] = phone
                if not a.shell:
                    # Started before it is published: the main loop takes a published thread that isn't alive as finished.
                    thread = threading.Thread(target=ssh, args=(phone,), daemon=True)
                    thread.start()
                    session.append(thread)
                return
            sleep(0.3)

    def ssh(target):
        # One session, held: a command every --every seconds for --hold seconds, then uname and a marker.
        rounds = max(1, int(a.hold / a.every))
        script = (f'uname -a; i=0; while [ $i -lt {rounds} ]; do echo "tick $i $(cat /proc/uptime 2>/dev/null || date)"; '
                  f'i=$((i+1)); sleep {a.every:g}; done; uname -a; echo ssh-ok')
        while not gone.is_set() and now() < link['until']:
            begun = stamp()
            command = ssh_command(a.key, target, link['name'], '-o', 'BatchMode=yes') + [script]
            status, text = runner(command, a.hold + 30)
            if status == 0 and 'ssh-ok' in text:
                results['ssh'] = text
                note('ssh session ended', began=begun, lines=text.strip().splitlines())
                return
            note('ssh try', began=begun, status=status, output=text.strip()[-300:])
            if text.count('tick') > 0:
                results['ssh_partial'] = text
                # The link dropped under the session; with a rejoin to wait for, try a whole session again.
                if a.rejoin <= 0:
                    return
            sleep(0.5)

    workers = [threading.Thread(target=ping6, daemon=True)]
    workers[0].start()
    while now() < link['until']:
        name = link['name']
        status, text = runner(['ifconfig', name], 5)
        if status != 0:
            note('interface gone')
            back = rejoin() if a.rejoin > 0 else None
            if not back:
                break
            link.update(name=back, until=max(link['until'], now() + a.duration))
            record['rejoins'] = record.get('rejoins', 0) + 1
            note('rejoined', name=back)
            continue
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
        if session and not session[0].is_alive():
            break
        if a.shell and results['phone']:
            break
        sleep(0.1)
    if a.shell and results['phone']:
        command = ssh_command(a.key, results['phone'], link['name'], '-t')
        print('\nThe phone is up. To connect from another terminal:\n  ' + ' '.join(command) + '\n'
              "Opening a shell now. It ends when you leave it or when the phone's session ends.\n", file=sys.stderr, flush=True)
        note('shell opened')
        status = shell(command)
        note('shell closed', status=status)
        gone.set()
        for worker in workers:
            worker.join(timeout=10)
        record.update(first_active_s=first['active'], first_inet_s=first['inet'], traffic=traffic, ping6=results['ping6'],
                      shell_status=status)
        return finish(0, f'interactive shell ended with status {status}')
    gone.set()
    for worker in workers + session:
        worker.join(timeout=a.hold + 40)
    record.update(first_active_s=first['active'], first_inet_s=first['inet'], traffic=traffic,
                  ping6=results['ping6'], ssh=results['ssh'], ssh_partial=results['ssh_partial'],
                  )
    if results['ssh']:
        return finish(0, f'ssh session of {a.hold:g} s ran on the phone')
    if results['ping6']:
        return finish(1, 'frames both ways (ping6), ' + ('the session broke' if results['ssh_partial'] else 'no ssh session'))
    return finish(3, 'no reply from the phone')


if __name__ == '__main__':
    sys.exit(main())
