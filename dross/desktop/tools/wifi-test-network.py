#!/usr/bin/env python3
"""Saves a test network on a running dross machine and joins it, as a user would in Settings: through the machine's
`wifi` command (unix/probe/wifi.c, /dev/wifi), so the Wi-Fi owner keeps it in its private store on the device. Every
platform the same way; no image carries a network.

The networks are in ~/.config/dross/wifi-test-networks.conf (mode 0600), one per line: SSID, a tab, the passphrase
(an open network has none). The passphrase goes to the machine on the SSH session's standard input, never on a command
line, and nothing here prints or keeps it. The first time on a machine, its screen asks to allow the `wifi` command;
choose Always.

    wifi-test-network.py --host HOST SSID            save it, join it and wait up to 60 s for the connection
    wifi-test-network.py --host HOST SSID --forget   forget it again
"""
import argparse, os, stat, subprocess, sys
from pathlib import Path

CONF = Path.home() / '.config/dross/wifi-test-networks.conf'


def network(ssid, conf=CONF):
    """The passphrase saved for `ssid` ('' for an open network). The file must be the user's alone."""
    mode = conf.stat().st_mode
    if mode & (stat.S_IRWXG | stat.S_IRWXO):
        raise SystemExit(f'{conf} is readable by others (mode {stat.S_IMODE(mode):o}); chmod 600 it')
    for line in conf.read_text().splitlines():
        name, _, secret = line.partition('\t')
        if name == ssid:
            if secret and not (8 <= len(secret) <= 63 and all(0x20 <= ord(c) < 0x7f for c in secret)):
                raise SystemExit(f'{ssid!r}: the passphrase is not 8-63 printable ASCII characters')
            return secret
    raise SystemExit(f'{ssid!r} is not in {conf}')


def ssh(args, command, *, stdin=None):
    """Runs `command` on the machine; its output passes through (the wifi command never prints a passphrase)."""
    # The host keys ship.py keeps for dross machines.
    known = args.key.resolve().with_name(args.key.name + '.known_hosts') if args.key else Path.home() / '.ssh/known_hosts.oscar'
    options = ['-o', 'BatchMode=yes', '-o', 'ConnectTimeout=5', '-o', 'StrictHostKeyChecking=accept-new',
               '-o', f'UserKnownHostsFile={known}']
    if args.key:
        options += ['-i', str(args.key.resolve()), '-o', 'IdentitiesOnly=yes']
    if args.port:
        options += ['-p', str(args.port)]
    return subprocess.run(['ssh', *options, f'root@{args.host}', command], input=stdin, text=True).returncode


def quoted(ssid):
    return "'" + ssid.replace("'", "'\\''") + "'"


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('ssid')
    parser.add_argument('--host', default=os.environ.get('OSCAR_HOST'))
    parser.add_argument('--port', type=int)
    parser.add_argument('--key', type=Path, help='the private key for root there, if ssh does not offer one already')
    parser.add_argument('--forget', action='store_true', help='forget the network instead')
    parser.add_argument('--wait', type=int, default=60, help='seconds to wait for the connection (default 60)')
    args = parser.parse_args()
    if not args.host:
        parser.error('set OSCAR_HOST or use --host')
    if not 1 <= len(args.ssid.encode()) <= 32:
        parser.error('an SSID is 1 to 32 bytes')
    name = quoted(args.ssid)
    if args.forget:
        sys.exit(ssh(args, f'wifi forget {name}'))
    secret = network(args.ssid)
    saved = ssh(args, f'wifi save {name}' if secret else f'wifi save --open {name}', stdin=secret + '\n' if secret else '')
    del secret
    if saved:
        sys.exit(f'{args.ssid} was not saved')
    # The owner also joins a saved network by itself once it hears it: a refused join (no scan yet) still waits.
    if ssh(args, f'wifi join {name}; wifi wait {args.wait}'):
        sys.exit(f'{args.ssid} was saved but not joined within {args.wait} s')


if __name__ == '__main__':
    main()
