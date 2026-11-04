#!/usr/bin/env python3
"""Build an isolated LCD Deck desktop image. Never stages USB or selects a boot."""
import argparse
import io
import ipaddress
import json
import os
from pathlib import Path
import shutil
import subprocess
import tarfile
from build import ROOT, package, run

OUT = ROOT / 'target/deck-desktop'
FW_NAMES = ['sdma', 'pfp', 'me', 'ce', 'mec', 'mec2', 'rlc', 'asd', 'toc']


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--firmware', type=Path, required=True, help='captured vangogh_*.bin directory')
    parser.add_argument('--host-key', type=Path, required=True, help='dedicated Dropbear host key')
    parser.add_argument('--authorized-key', type=Path, required=True, help='development SSH public key')
    parser.add_argument('--address', type=ipaddress.IPv4Interface, required=True, help='reserved dock IPv4/prefix')
    parser.add_argument('--gateway', type=ipaddress.IPv4Address, required=True)
    parser.add_argument('--check', action='store_true', help='bounded presentation checks, then reboot')
    args = parser.parse_args()
    for path in [args.host_key, args.authorized_key, *[args.firmware / f'vangogh_{n}.bin' for n in FW_NAMES]]:
        if not path.is_file():
            parser.error(f'Missing input: {path}')
    if args.gateway not in args.address.network:
        parser.error('gateway must be on the dock subnet')
    OUT.mkdir(parents=True, exist_ok=True)
    run(['python3', ROOT / 'deck/fetch-mesa.py'])
    mesa = ROOT / 'target/deck-mesa/rootfs'
    # The Unix build supplies the pinned static BusyBox, Dropbear, PTY bridge
    # and Netstack3 service. Its test identities are not copied into this image.
    run(['python3', ROOT / 'unix/build.py'])
    driver = ROOT.parent / 'driver'
    subprocess.run(['sh', 'gpud/build-musl.sh'], cwd=driver, check=True)
    desktop = ROOT / 'desktop'
    environment = dict(os.environ, DROSS_MUSL_LIBC=str(mesa / 'lib/ld-musl-x86_64.so.1'))
    subprocess.run(['sh', 'gpu/build-musl.sh'], cwd=desktop, env=environment, check=True)
    sysroot = subprocess.check_output(['rustc', '--print', 'sysroot'], text=True).strip()
    environment.update(CC=str(desktop / 'target/gpu-musl/tools/cc'),
        OSCAR_MUSL_SHARED=environment['DROSS_MUSL_LIBC'],
        OSCAR_MUSL_UNWIND=f'{sysroot}/lib/rustlib/x86_64-unknown-linux-musl/lib/self-contained/libunwind.a')
    subprocess.run(['sh', 'client/build.sh', str(OUT / 'client')], cwd=driver, env=environment, check=True)
    run(['zig', 'cc', '-target', 'x86_64-linux-musl', '-static', '-O2',
         ROOT / 'deck/logdump.c', '-o', OUT / 'logdump'])
    target = OUT / 'cargo'
    run(['cargo', 'build', '-p', 'dross', '--features', 'unix', '--release',
         '--target', 'x86_64-unknown-none', '--target-dir', target])
    run(['cargo', 'build', '-p', 'init', '-p', 'pcid', '-p', 'usbd', '-p', 'deck-watchdog',
         '--release', '--target', 'x86_64-unknown-none', '--target-dir', target])
    run(['cargo', 'build', '--manifest-path', desktop / 'Cargo.toml', '-p', 'oscar-desktop-native',
         '--features', 'native', '--bins', '--release', '--target', 'x86_64-unknown-none'])
    stage(args, mesa, target)


def stage(args, mesa, target):
    binaries = target / 'x86_64-unknown-none/release'
    desktop = ROOT / 'desktop'
    unix = ROOT / 'unix/target'
    gpu = desktop / 'target/gpu-musl/bin'
    busybox = unix / 'src/busybox-1.37.0'
    files = {name: (binaries / name).read_bytes() for name in ['init', 'pcid', 'usbd', 'deck-watchdog']}
    files['dross.elf'] = (binaries / 'dross').read_bytes()
    files['gpud'] = (ROOT.parent / 'driver/target/gpud-musl/bin/gpud').read_bytes()
    files['unix-netd'] = (unix / 'native/x86_64-unknown-none/release/unix-netd').read_bytes()
    files['unix-terminal-bridge'] = (unix / 'native/x86_64-unknown-linux-musl/release/unix-terminal-bridge').read_bytes()
    for name in ['oscar-session', 'oscar-terminal']:
        files[name] = (desktop / 'target/x86_64-unknown-none/release' / name).read_bytes()
    for name in ['oscar-windowd-gpu', 'oscar-scanoutcheck']:
        files[name] = (gpu / name).read_bytes()
    files['busybox'] = (busybox / 'busybox').read_bytes()
    rootfs = io.BytesIO()
    with tarfile.open(fileobj=rootfs, mode='w', format=tarfile.USTAR_FORMAT) as tar:
        def data(name, content, mode=0o644):
            info = tarfile.TarInfo(name)
            info.size, info.mode = len(content), mode
            tar.addfile(info, io.BytesIO(content))
        for name in ['lib', 'usr']:
            tar.add(mesa / name, arcname=name)
        for name in FW_NAMES:
            tar.add(args.firmware / f'vangogh_{name}.bin', arcname=f'lib/firmware/amdgpu/vangogh_{name}.bin')
        tar.add(ROOT.parent / 'driver/platform/tests/data/steamdeck-lcd-discovery.bin', arcname='discovery.bin')
        for name in ['oscar-vkcheck', 'oscar-vkshare']:
            tar.add(gpu / name, arcname=f'usr/bin/{name}')
        tar.add(OUT / 'client/libgpud_drm.so', arcname='usr/lib/libgpud_drm.so')
        tar.add(OUT / 'client/drminfo', arcname='usr/bin/drminfo')
        tar.add(OUT / 'logdump', arcname='usr/bin/logdump')
        tar.add(unix / 'src/dropbear-2026.94/dropbear', arcname='usr/sbin/dropbear')
        tar.add(busybox / 'busybox', arcname='bin/busybox')
        data('etc/dropbear/hostkey', args.host_key.read_bytes(), 0o600)
        data('root/.ssh/authorized_keys', args.authorized_key.read_bytes(), 0o600)
        data('etc/passwd', b'root:x:0:0:root:/root:/bin/sh\n')
        data('etc/group', b'root:x:0:\n')
        for name in (busybox / 'busybox.links').read_text().splitlines():
            info = tarfile.TarInfo(name.lstrip('/'))
            info.type, info.linkname, info.mode = tarfile.SYMTYPE, '/bin/busybox', 0o777
            tar.addfile(info)
    files['rootfs.tar'] = rootfs.getvalue()
    graphics = dict(LD_LIBRARY_PATH='/usr/lib:/lib', LD_PRELOAD='/usr/lib/libgpud_drm.so',
        VK_DRIVER_FILES='/usr/share/vulkan/icd.d/radeon_icd.x86_64.json', GPUD_SOCKET='/tmp/gpud.sock')
    environment = ' '.join(f'{k}={v}' for k, v in graphics.items())
    values = ' '.join(f'%{k}={v}' for k, v in graphics.items())
    geometry = ('%width=$display-width %height=$display-height %stride=$display-stride '
                '%format=$display-format %offset=0 %rotation=90 %gpu-bus=4')
    conf = [
        'physical watchdog 0xfed80000 4096', 'channel seat 2', 'channel terminal',
        'channel scanout', 'channel ethernet', 'channel netready', 'netservice network',
        'native usbd @ethernet=ethernet @seat=seat %width=1280 %height=800',
        'native usbd @seat=seat %controller=0x0404 %width=1280 %height=800',
        f'native unix-netd @ethernet=ethernet @network=service @netready=ready %ip={args.address.ip} '
            f'%prefix={args.address.network.prefixlen} %gateway={args.gateway}',
        'wait netready 15000',
        f'start busybox env /usr/sbin/dropbear -F -s -r /etc/dropbear/hostkey -p {args.address.ip}:2222',
        'start gpud @scanout=display serve --discovery /discovery.bin --socket /tmp/gpud.sock 0000:04:00.0',
        'sleep 1500',
        f'check busybox 0 env {environment} /usr/bin/oscar-vkcheck --bus 4',
        f'check busybox 0 env {environment} /usr/bin/oscar-vkshare --bus 4',
    ]
    if args.check:
        conf += [f'check oscar-scanoutcheck 0 @display=display @scanout=scanout '
                 f'@module/oscar-windowd-gpu=windowd-gpu {geometry} {values}', 'sleep 5000', 'reboot']
    else:
        conf += ['native deck-watchdog @watchdog=resource/physical',
                 'start unix-terminal-bridge @terminal=terminal %columns=100 %rows=27',
                 'native oscar-session @display=display @scanout=scanout @seat=input @terminal=terminal '
                 '@module/oscar-windowd-gpu=module/oscar-windowd-gpu '
                 '@module/oscar-terminal=module/oscar-terminal %app=terminal '
                 f'%client-width=800 %client-height=500 {geometry} {values}']
    files.update({'init.conf': ('\n'.join(conf) + '\n').encode(), 'entropy.seed': os.urandom(32),
                  'watchdog.seconds': b'120\n', 'boot.trace': b'1\n'})
    (OUT / 'init.conf').write_bytes(files['init.conf'])
    shutil.copy2(ROOT / 'target/deck-mesa/manifest.json', OUT / 'mesa-manifest.json')
    package(files, target, OUT)


if __name__ == '__main__':
    main()
