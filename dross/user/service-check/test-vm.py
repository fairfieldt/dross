#!/usr/bin/env python3
"""Check init's service lines in an AArch64 QEMU guest (DRIVER-RESTART.md).

service-check runs as a `service` and exits on its own once: init must start it again. Then a new build is
shipped to /tmp/services/service-check and `initctl restart service-check` run, as ship.py --restart does: init must ask the running program to stop,
take its handoff (bytes and a page of memory) and start the shipped program, which must read both. Build first,
from dross/:
  sh aarch64/build.sh virtio
  cargo build --release --target aarch64-unknown-none -p dross-serviced -p service-check
"""
import argparse
import io
from pathlib import Path
import shutil
import sys
import tarfile

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'aarch64'))
import guest

# Run 1 exits early and init waits five seconds before run 2; ship only once run 2 runs the built-in program.
# A capsule written by another program stands in for a kernel hardware capsule; each start must read it whole.
# The wait also ends init's early pass, so the service line runs after the capsule is written.
CONF = '''channel hardware/check
channel done
native service-check %write-capsule=1 @hardware/check=capsule @done=done
wait done 10000
service service-check %exit-first=1 %handoff-pages=100 %handoff-bytes=100000 %handoff-bad=4 @hardware/check=capsule
service boot-shipped %exit-first=1 %shipped=/service-check.shipped
service pair %service=pair-a
service pair %service=pair-b
sleep 8000
check /bin/busybox 0 sh /ship-service-check.sh
sleep 9000
check /bin/busybox 0 sh /ship-zero.sh
check /bin/busybox 0 sh /ship-pair.sh
sleep 9000
check /usr/bin/initctl 0 restart service-check
sleep 6000
reboot
'''


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--work', type=Path, required=True, help='new directory for the bundle and the guest log')
    args = parser.parse_args()
    work = args.work.resolve()
    work.mkdir(parents=True, exist_ok=False)
    program = guest.NATIVE / 'service-check'
    # The shipped build: the same program, as a file in the Unix root rather than a boot module.
    rootfs = work / 'rootfs.tar'
    shutil.copyfile(guest.UNIX / 'esp/modules/rootfs.tar', rootfs)
    # init splits its lines on spaces, so the shell command lives in a script.
    # As ship.py --restart does: write the file, then ask init to restart the service.
    script = b'mkdir -p /tmp/services && cp /service-check.shipped /tmp/services/service-check && /usr/bin/initctl restart service-check\n'
    # The same build with one zero byte after it: its pages are identical, but it is a different file.
    zero = b'cp /service-check.zero /tmp/services/service-check && /usr/bin/initctl restart service-check\n'
    # One program on two lines with their own names: one build, restarted on both by the program's name.
    pair = b'cp /service-check.shipped /tmp/services/pair && /usr/bin/initctl restart pair\n'
    with tarfile.open(rootfs, 'a', format=tarfile.USTAR_FORMAT) as archive:
        for name, data in [('service-check.shipped', program.read_bytes()), ('ship-service-check.sh', script),
                           ('service-check.zero', program.read_bytes() + b'\0'), ('ship-zero.sh', zero),
                           ('ship-pair.sh', pair)]:
            entry = tarfile.TarInfo(name)
            entry.mode, entry.size = 0o755, len(data)
            archive.addfile(entry, io.BytesIO(data))
    # boot-shipped: a build already shipped at boot runs from the start; one that fails at once gives way to the
    # built-in, for good.
    modules = [('rootfs.tar', rootfs), ('serviced', guest.NATIVE / 'serviced'), ('service-check', program),
               ('boot-shipped', program), ('pair', program)]
    machine = guest.Guest(work, CONF, modules=modules, rootfs=False)
    try:
        machine.wait_for(b'service-check: start 5', 150)
        machine.finish(30)
    finally:
        machine.close()
    log = machine.output.decode(errors='replace')
    needed = [
        'service-check: capsule written Ok(())',
        'service-check: start 1, no handoff',
        'service-check: start 1, capsule "capsule" with 1 handles, page intact',
        'service-check: start 2, capsule "capsule" with 1 handles, page intact',
        'service-check: start 3, capsule "capsule" with 1 handles, page intact',
        'service-check: exiting on my own',
        'service service-check: exited with 3',
        'service-check: start 2, no handoff',
        'service service-check: restarting for initctl',
        'initctl: Restart service-check: done',
        'service-check: stopped, handing over',
        # 100 pages and 100,000 bytes are more than one message carries: they follow on a channel of their own. A
        # typed handoff: its header, the words, the bytes, and each page's recorded kind and rights.
        'service-check: stopped, handing over',
        'service service-check: start 3, shipped',
        'service-check: start 3, handoff "from start 2" with 100 handles, page intact, bytes intact',
        'service service-check: start 4, shipped',
        'service-check: start 4, handoff "from start 3" with 100 handles, page intact, bytes intact',
        # Run 4 puts in a handle it cannot transfer: nothing is handed over, and run 5 starts cold.
        'service: handoff refused: handle 100 of 101 cannot be transferred',
        'service-check: could not hand over: AccessDenied',
        'service-check: start 5, no handoff',
        'service pair-a: start 2, shipped',
        'service pair-b: start 2, shipped',
        'service boot-shipped: start 1, shipped',
        'service boot-shipped: the shipped build failed at its start; the next start runs the built-in',
        'service boot-shipped: start 2\r',
    ]
    missing = [line for line in needed if line not in log]
    if 'service boot-shipped: start 3' in log or 'service boot-shipped: start 2, shipped' in log:
        missing.append('boot-shipped kept to the built-in')
    if missing:
        raise SystemExit('missing from the guest log: ' + '; '.join(missing) + f' (see {machine.log})')
    print('service restart and handoff: pass')


if __name__ == '__main__':
    main()
