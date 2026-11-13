#!/usr/bin/env python3
"""Load the J413 kernel entry probe with a 60-second watchdog reset."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import runpy
import struct
import subprocess
import sys
import tempfile
import time
from held_observation import admit as admit_observed
from observed_reset_qualification import admit as admit_observed_reset
from restart_qualification import admit as admit_restart, MARKER
from urgent_low_qualification import admit as admit_urgent, MARKER as URGENT_MARKER

ROOT = Path(__file__).resolve().parents[2]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('image', type=Path, help='dross Linux-format AArch64 Image')
    parser.add_argument('--tools', type=Path, default=ROOT / 'target/apple-m2')
    parser.add_argument('--initrd', type=Path, help='DROSSRV1 RAM-loaded application bundle')
    parser.add_argument('--runtime', type=int, default=0, help='interactive watchdog session in seconds; requires apple-watchdog in the desktop')
    parser.add_argument('--open-session', action='store_true',
                        help='feed the watchdog until the session is ended on the machine (launcher, power button, reboot)')
    parser.add_argument('--restart-qualification', type=Path, help='exact compile-time qualification build manifest')
    parser.add_argument('--urgent-low-qualification', type=Path, help='exact private LOW/control build manifest')
    parser.add_argument('--urgent-low-elf', type=Path, help='exact ELF bound to the LOW/control Image')
    parser.add_argument('--agx-held-observation', type=Path, help='exact held-only wired observation manifest')
    parser.add_argument('--agx-observed-reset',type=Path,help='exact inhibited observed reset/control manifest')
    args = parser.parse_args()
    if not 0 <= args.runtime <= 86400:
        parser.error('--runtime must be between 0 and 86400 seconds')
    if args.open_session and (args.runtime or args.restart_qualification or args.urgent_low_qualification
                              or args.agx_held_observation or args.agx_observed_reset):
        parser.error('--open-session takes no --runtime or qualification profile')
    tools = args.tools.resolve()
    image = args.image.resolve()
    header = image.read_bytes()[:64]
    if len(header) != 64 or header[56:60] != b'ARM\x64':
        parser.error('Provide a Linux-format AArch64 Image.')
    if struct.unpack_from('<Q', header, 24)[0] >> 1 & 3 != 1:
        parser.error('The entry probe requires a 4 KiB page Image.')
    try:
        if sum(bool(v) for v in [args.urgent_low_qualification,args.restart_qualification,args.agx_held_observation,args.agx_observed_reset])>1:
            raise ValueError('Qualification profiles cannot be combined')
        urgent = admit_urgent(args.image, args.initrd, args.urgent_low_qualification, args.urgent_low_elf, args.runtime)
        observed_reset=admit_observed_reset(args.image,args.initrd,args.agx_observed_reset,args.runtime)
        qualification = admit_restart(image, args.initrd, args.restart_qualification, args.runtime) if not observed_reset else None
        observation = admit_observed(args.image,args.initrd,args.agx_held_observation,args.runtime)
    except (ValueError, KeyError, OSError, UnicodeError, TypeError) as error:
        parser.error(str(error))
    if not os.environ.get('M1N1DEVICE'):
        parser.error('Set M1N1DEVICE to the verified m1n1 proxy port.')
    if args.initrd:
        with args.initrd.open('rb') as bundle:
            if bundle.read(8) != b'DROSSRV1':
                parser.error('Provide a DROSSRV1 application bundle.')
    manifest = json.loads((tools / 'host-tools.json').read_text())
    dtb = tools / 't8112-j413.dtb'
    source = tools / 'vendor/m1n1'
    for path, key in [(dtb, 'dtb_sha256'), (source / 'build/m1n1.bin', 'm1n1_sha256')]:
        if hashlib.sha256(path.read_bytes()).hexdigest() != manifest[key]:
            parser.error(f'{path} differs from the host tools manifest.')
    os.environ['LLDDIR'] = manifest['proxy_linker_dir']
    sys.path.insert(0, str(source / 'proxyclient'))
    from m1n1.proxy import M1N1Proxy
    from m1n1.setup import p, u
    if p.get_chipid() != 0x8112:
        raise RuntimeError('This probe requires T8112.')
    wdt, _ = u.adt['/arm-io/wdt'].get_reg(0)
    if wdt != 0x23d2b0000:
        raise RuntimeError('Unexpected T8112 watchdog')
    original_boot = M1N1Proxy.kboot_boot

    def guarded_boot(proxy, kernel):
        from m1n1.setup import u
        if proxy.get_chipid() != 0x8112:
            raise RuntimeError('This probe requires T8112.')
        base, _ = u.adt['/arm-io/wdt'].get_reg(0)
        if base != 0x23d2b0000:
            raise RuntimeError(f'Unexpected T8112 watchdog at {base:#x}')
        # m1n1 src/wdt.c register layout; the T8112 DTS supplies its 24 MHz reference clock.
        # Arm only after the Image and personalized FDT are ready, immediately before handoff.
        proxy.write32(base + 0x14, 24_000_000 * 60)
        proxy.write32(base + 0x10, 0)
        proxy.write32(base + 0x1c, 4)
        print(f'Watchdog reset armed for 60 seconds; host-monotonic={time.monotonic():.6f}', flush=True)
        original_boot(proxy, kernel)
        # Bare-metal handoff ends proxy service; observe the panel and watchdog instead of entering a USB terminal.
        print('Kernel handoff accepted.', flush=True)
        raise SystemExit(0)

    M1N1Proxy.kboot_boot = guarded_boot
    loader = source / 'proxyclient/tools/linux.py'
    # Keep the pinned template intact; this field records this load's UTC, not bundle packaging time.
    with tempfile.TemporaryDirectory(prefix='boot-dtb-', dir=tools) as directory:
        boot_dtb = Path(directory) / 'j413.dtb'
        boot_dtb.write_bytes(dtb.read_bytes())
        def chosen(name, value):
            subprocess.run(['fdtput', '-tx', str(boot_dtb), '/chosen', name,
                            f'{value >> 32:x}', f'{value & 0xffffffff:x}'], check=True)
        chosen('dross,boot-epoch', 1)
        chosen('dross,watchdog-seconds', 2**64 - 1 if args.open_session else args.runtime)
        if observed_reset:
            chosen('dross,recovery-watchdog-seconds',60)
            subprocess.run(['fdtput','-ts',str(boot_dtb),'/chosen','dross,restart-qualification',MARKER.decode()],check=True)
            print(f'Observed reset cohort={observed_reset["cohort"]}; kernel reset inhibited; original epoch/deadline; source={observed_reset["source_commit"]}',flush=True)
        if qualification:
            chosen('dross,recovery-watchdog-seconds', 60)
            subprocess.run(['fdtput', '-ts', str(boot_dtb), '/chosen', 'dross,restart-qualification', MARKER.decode()], check=True)
            print(f'Restart qualification: cohort={qualification["cohort"]}; kernel reset inhibited; source={qualification["source_commit"]}; Image={qualification["image_sha256"]}', flush=True)
        if urgent:
            chosen('dross,recovery-watchdog-seconds', 60)
            if urgent['cohort'] == 'urgent-window':
                subprocess.run(['fdtput', '-ts', str(boot_dtb), '/chosen', 'dross,urgent-low-qualification', URGENT_MARKER.decode()], check=True)
            print(f'Urgent LOW cohort={urgent["cohort"]}; source={urgent["source_commit"]}; Image={urgent["image_sha256"]}', flush=True)
        prepared_size = boot_dtb.stat().st_size
        original_prepare = M1N1Proxy.kboot_prepare_dt

        def fresh_prepare(proxy, address):
            # Refresh after the potentially large RAM upload. Replacing the fixed-width field cannot grow the allocation.
            epoch = int(time.time())
            chosen('dross,boot-epoch', epoch)
            if boot_dtb.stat().st_size != prepared_size:
                raise RuntimeError('Per-boot DTB changed size')
            proxy.iface.writemem(address, boot_dtb.read_bytes())
            print(f'Per-boot DTB: UTC {epoch}, SHA-256 {hashlib.sha256(boot_dtb.read_bytes()).hexdigest()}', flush=True)
            return original_prepare(proxy, address)

        M1N1Proxy.kboot_prepare_dt = fresh_prepare
        sys.argv = [str(loader), '--compression', 'none', str(image), str(boot_dtb)]
        if args.initrd:
            sys.argv.append(str(args.initrd.resolve()))
        runpy.run_path(str(loader), run_name='__main__')


if __name__ == '__main__':
    main()
