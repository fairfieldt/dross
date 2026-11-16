#!/usr/bin/env python3
"""How scripts on pinkerton reach hallow (Dross on the MacBook Air M2): by name, never by a fixed LAN address.

Hallow takes its wired and Wi-Fi addresses by DHCP, so they can change. Its tailnet name answers only once tailscaled
is up, about 30 s after boot, and never in images without tailscaled; SSH answers from about 17 s. The router names it
`hallow` from its DHCP request, but pinkerton's resolver sends a bare `hallow` to MagicDNS, where an old offline
machine holds that name, so the router is asked directly. Both links send that name and the router keeps Wi-Fi's
address for it, so the wired address is read from hallow itself.

  host()        the name to reach hallow by: $HALLOW_HOST, else the tailnet name if its SSH answers, else the router's
  names(conf)   what to try in turn while hallow boots: $HALLOW_HOST alone; else the wired address an image's
                init.conf pins (older test images, which have no DHCP name); else the router's and the tailnet name
  wired()       eth0's IPv4 address, read over SSH; wifi() eth1's. None if hallow doesn't answer

`hallow_host.py` reports what each step finds; `hallow_host.py host|wired|wifi` prints just that.
"""
import os
import re
import secrets
import socket
import struct
import subprocess
import sys
from pathlib import Path

TAILNET = 'hallow-dross-1'
ROUTER = '192.168.0.1'
DHCP_NAME = 'hallow'
KEY = Path.home() / '.config/dross/apple-m2-20261110/aarch64/test-client'
SSH = ['/usr/bin/ssh', '-i', str(KEY), '-o', 'IdentitiesOnly=yes', '-o', 'BatchMode=yes', '-o', 'ConnectTimeout=5',
       '-o', 'StrictHostKeyChecking=no', '-o', 'UserKnownHostsFile=/dev/null', '-o', 'LogLevel=ERROR']


def answers(name, timeout=2.0):
    """True if `name` takes a TCP connection on port 22 within `timeout` s."""
    try:
        with socket.create_connection((name, 22), timeout=timeout):
            return True
    except OSError:
        return False


def router(name=DHCP_NAME, server=ROUTER, timeout=1.0):
    """The IPv4 address the router's DNS gives its DHCP client `name`, or None. One UDP query, no dependencies."""
    ident = secrets.randbits(16)
    query = (struct.pack('>6H', ident, 0x0100, 1, 0, 0, 0)
             + b''.join(bytes([len(label)]) + label.encode() for label in name.split('.')) + b'\0'
             + struct.pack('>2H', 1, 1))
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as s:
        s.settimeout(timeout)
        try:
            s.sendto(query, (server, 53))
            reply = s.recv(1500)
        except OSError:
            return None
    if len(reply) < 12:
        return None
    got, flags, questions, count = struct.unpack('>4H', reply[:8])
    if got != ident or flags & 0x000f:
        return None
    at = 12
    for _ in range(questions + count):
        # A name: labels, or a compression pointer that ends it.
        while at < len(reply) and reply[at] and reply[at] < 0xc0:
            at += 1 + reply[at]
        at += 2 if at < len(reply) and reply[at] >= 0xc0 else 1
        if questions:
            questions -= 1
            at += 4
            continue
        kind, _, _, length = struct.unpack('>2HIH', reply[at:at + 10])
        at += 10
        if kind == 1 and length == 4:
            return socket.inet_ntoa(reply[at:at + 4])
        at += length
    return None


def pinned(conf):
    """The wired address an image's init.conf fixes (`%ip=` on the wired netd line), or None."""
    match = re.search(r'^native unix-netd @ethernet=ethernet\b.*?%ip=([0-9.]+)', conf or '', re.M)
    return match[1] if match else None


def names(conf=None):
    """Names to try in turn: the LAN first, as it answers before tailscaled is up."""
    if os.environ.get('HALLOW_HOST'):
        return [os.environ['HALLOW_HOST']]
    if pinned(conf):
        return [pinned(conf)]
    return [name for name in (router(), TAILNET) if name]


def host():
    """The name to reach hallow by. Raises LookupError if neither the tailnet nor the router knows it."""
    if os.environ.get('HALLOW_HOST'):
        return os.environ['HALLOW_HOST']
    if answers(TAILNET):
        return TAILNET
    address = router()
    if address is None:
        raise LookupError(f'hallow: {TAILNET} did not answer on port 22 and the router {ROUTER} has no `{DHCP_NAME}`')
    if not answers(address):
        print(f'hallow_host: nothing answered on port 22 ({TAILNET}, {DHCP_NAME} = {address}); using {address}',
              file=sys.stderr)
    return address


def link_address(link, target=None, ssh=None, timeout=20):
    """`link`'s IPv4 address on the running hallow, or None. BusyBox there has no `ip` or `ifconfig`, so this reads
    netd's last DHCP line for the link from the kernel log (the second link's say ` on link 2`), or `ip` where a
    shipped Linux root has it. `ssh` is the command up to the target, e.g. one run through `gpuq run`."""
    command = (f'ip -4 -o addr show dev {link} 2>/dev/null; '
               '/usr/bin/kmsg 2>/dev/null | /bin/busybox grep "netd: DHCP "')
    second = link == 'eth1'
    for name in [target] if target else names():
        try:
            result = subprocess.run([*(ssh or SSH), f'root@{name}', command], capture_output=True, text=True,
                                    timeout=timeout)
        except subprocess.TimeoutExpired:
            continue
        if result.returncode not in (0, 1):
            continue
        found = re.search(r'\binet ([0-9.]+)/', result.stdout)
        if found:
            return found[1]
        address = None
        for line in result.stdout.splitlines():
            text = line.split(';', 1)[-1]
            if 'netd: DHCP ' not in text or (' on link 2' in text) != second:
                continue
            lease = re.search(r'DHCP (?:bound|renewed) ([0-9.]+)', text)
            address = lease[1] if lease else (None if 'lost the address' in text else address)
        return address
    return None


def wired(target=None, ssh=None):
    return link_address('eth0', target, ssh)


def wifi(target=None, ssh=None):
    return link_address('eth1', target, ssh)


def main():
    if sys.argv[1:] in (['host'], ['wired'], ['wifi']):
        value = {'host': host, 'wired': wired, 'wifi': wifi}[sys.argv[1]]()
        if value is None:
            sys.exit(f'hallow_host: no {sys.argv[1]} address: hallow did not answer')
        print(value)
        return
    if sys.argv[1:]:
        sys.exit('usage: hallow_host.py [host|wired|wifi]')
    print(f'HALLOW_HOST: {os.environ.get("HALLOW_HOST") or "(not set)"}')
    print(f'{TAILNET}: {"answers" if answers(TAILNET) else "no answer"} on port 22')
    address = router()
    print(f'router {ROUTER}: {DHCP_NAME} = {address or "(unknown)"}'
          + (f', {"answers" if answers(address) else "no answer"} on port 22' if address else ''))
    print(f'names: {names()}')
    try:
        print(f'host: {host()}')
    except LookupError as error:
        print(f'host: none ({error})')
    print(f'wired: {wired() or "(none)"}')
    print(f'wifi: {wifi() or "(none)"}')


if __name__ == '__main__':
    main()
