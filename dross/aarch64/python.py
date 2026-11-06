#!/usr/bin/env python3
"""Boots Alpine's CPython on a root on a virtio disk, running linux/python/tests/SCRIPT, as linux/python/run-test.sh does
on x86. The log is target/python/aarch64/SCRIPT.log. Needs aarch64/build.sh virtio and unix/build.py --arch aarch64.

  usage: aarch64/python.py [--timeout SECONDS] SCRIPT [ARGS...]"""
import argparse
from pathlib import Path
import shutil
import subprocess
import sys

from guest import Guest, ROOT, UNIX, VIRTIOD

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument('--timeout', type=int, default=600)
parser.add_argument('--cpus', type=int, default=4)
parser.add_argument('script')
parser.add_argument('arguments', nargs=argparse.REMAINDER)
args = parser.parse_args()
out = ROOT / 'target/python/aarch64'
subprocess.run([sys.executable, str(ROOT / 'linux/python/fetch-alpine.py'), '--arch', 'aarch64'], check=True)
extra = out / 'extra'
shutil.rmtree(extra, ignore_errors=True)
(extra / 'etc').mkdir(parents=True)
shutil.copytree(ROOT / 'linux/python/tests', extra / 'test')
(extra / 'etc/hosts').write_text('127.0.0.1 localhost\n::1 localhost\n')
(extra / 'etc/resolv.conf').write_text('nameserver 127.0.0.1\n')
image = out / 'root.img'
subprocess.run([sys.executable, str(ROOT / 'linux/mkroot.py'), str(image), '1024', str(UNIX / 'esp/modules/rootfs.tar'),
                str(out / 'alpine-python.tar'), str(extra)], check=True, stdout=subprocess.DEVNULL)
conf = (f'check-timeout {args.timeout * 1000}\nchannel disk\nchannel rootup\nchannel ethernet\nchannel netready\nnetservice net\n'
        + VIRTIOD.format(extra='@disk=disk @ethernet=ethernet')
        + 'native unix-netd @ethernet=ethernet @net=service @netready=ready\n'
        'native fsd @disk=block @rootfs=service @rootup=ready %writable=1 %epoch=$boot-epoch\n'
        'root rootfs rootup 30000\nwait netready 60000\n'
        f'check /usr/bin/python3 0 /test/{args.script} {" ".join(args.arguments)}\nreboot\n')
work = out / f'{args.script}.run'
work.mkdir(exist_ok=True)
guest = Guest(work, conf, disk=image, cpus=args.cpus, modules=[('unix-netd', UNIX / 'esp/modules/unix-netd')],
              arguments=['-netdev', 'user,id=net', '-device', 'virtio-net-device,netdev=net'])
try:
    guest.wait_for(b'aarch64: shutdown', args.timeout + 60)
    guest.child.wait(timeout=10)
    guest.reader.join(timeout=5)
finally:
    guest.close()
    shutil.copy(guest.log, out / f'{args.script}.log')
print((out / f'{args.script}.log'))
print(b'aarch64: shutdown (success)' in guest.output and 'init passed' or 'init failed')
