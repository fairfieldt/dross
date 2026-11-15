#!/usr/bin/env python3
"""The key root logs in with on each machine: one per machine, kept on the Mac (pinkerton) in ~/.config/dross, never in
an image. An image authorizes only its public half (desktop_graph.ssh_root); each machine makes its own host key.

    python3 desktop/tools/machine_keys.py MACHINE          the private key's path, for ssh -i, ship.py --key
    python3 desktop/tools/machine_keys.py MACHINE --public the public half's, for a builder's --authorized-key
    python3 desktop/tools/machine_keys.py MACHINE --make   makes the pair (on the Mac, once)

A builder elsewhere (voyage) needs only the public half: copy it to the same path there. Test-only images keep their
own throwaway keys.
"""
import argparse
import subprocess
import sys
from pathlib import Path

ROOT = Path.home() / '.config/dross'
# Machine -> its key, by the name builders and tools use: a catalog platform, or a phone's board.
KEYS = {
    'hallow': ROOT / 'hallow/root',
    'indite': ROOT / 'indite/root',
    'enlight': ROOT / 'enlight/root',
    'deck': ROOT / 'deck/root',
    'five': ROOT / 'five/root',
    # The AArch64 QEMU desktop (aarch64/run-desktop.py) and the phones' QEMU twin keep theirs here too.
    'aarch64': ROOT / 'aarch64-vm/root',
    'fajita': ROOT / 'oneplus-6t/phone-client',
    'enchilada': ROOT / 'oneplus-6/phone-client',
}


def private(machine):
    """The private key's path. It must exist: made on the Mac with --make."""
    key = KEYS[machine]
    if not key.is_file():
        raise SystemExit(f'no key for {machine} at {key}: make it on the Mac with '
                         f'python3 desktop/tools/machine_keys.py {machine} --make')
    return key


def public(machine):
    """The public half's path, for an image to authorize. On a build machine other than the Mac, copy it there."""
    key = KEYS[machine].with_name(KEYS[machine].name + '.pub')
    if not key.is_file():
        raise SystemExit(f'no public key for {machine} at {key}: make the pair on the Mac with '
                         f'python3 desktop/tools/machine_keys.py {machine} --make, and copy the .pub here if this '
                         f'is another machine')
    return key


def make(machine):
    """Makes the machine's pair if there is none; returns the private key's path."""
    key = KEYS[machine]
    if not key.exists():
        key.parent.mkdir(parents=True, exist_ok=True)
        subprocess.run(['ssh-keygen', '-q', '-t', 'ed25519', '-N', '', '-C', f'dross-{machine}-root', '-f', str(key)],
                       check=True)
    return key


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument('machine', choices=sorted(KEYS))
    what = p.add_mutually_exclusive_group()
    what.add_argument('--public', action='store_true')
    what.add_argument('--make', action='store_true')
    a = p.parse_args()
    print(make(a.machine) if a.make else public(a.machine) if a.public else private(a.machine))


if __name__ == '__main__':
    sys.exit(main())
