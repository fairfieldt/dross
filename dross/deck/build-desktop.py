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
FW_NAMES = ['sdma', 'pfp', 'me', 'ce', 'mec', 'mec2', 'rlc', 'asd', 'toc', 'dmcub']
FONTS = ['NotoSans-Regular.ttf', 'NotoSansMono-Regular.ttf']
# With --six, Six's project and tools are on the --data disk. fsd gives Six the project from there and Linux programs see it under /data, so
# these two have to name one place.
SOURCE_ON_DISK, SOURCE_PATH = '/src', '/data/src'
TOOLS_PATH = '/data/tools'
# What linux/selfhost/fetch.py makes, to unpack under tools/ on the disk.
TOOL_TARS = ['rust.tar', 'alpine-cc.tar', 'rust-analyzer.tar']
# Whole directories, as tools look for what's in them by path.
TOOL_DIRECTORIES = ['usr/local', 'usr/include', 'usr/lib/gcc', 'usr/libexec/gcc', 'usr/libexec/git-core', 'usr/share/git-core',
                    'usr/x86_64-alpine-linux-musl']
# Scoped OpRegion grants from the tested LCD F7A0131 firmware. The service
# rejects any access outside these ranges; readiness is required before DMA.
ACPI_PORTS = [(0x62, 1), (0x66, 1), (0x64, 1), (0x6c, 1), (0x72, 2),
              (0x80, 4), (0xb0, 2), (0x400, 0x80), (0xc00, 2), (0xcd6, 2), (0xcd8, 8)]
ACPI_REGIONS = [(0x7cf3e000, 0x1000), (0x7cef5000, 0x2000), (0x7cf68000, 0x11000),
                (0x7cef8000, 0x2000), (0x7cae6000, 0x1000), (0xfe700000, 0x1000),
                (0xfed80000, 0x2000), (0xfedd5000, 0x1000), (0xfec13000, 0x1000),
                (0xfedc0000, 0x1000), (0xf8000000, 0x700000)]


def validate_wifi_credentials(path):
    """Validate a prepacked DWFI object without formatting any payload bytes."""
    status = path.stat()
    if status.st_uid != os.getuid() or status.st_mode & 0o077:
        raise ValueError('Wi-Fi credential file must be yours with no group/other access')
    if not 29 <= status.st_size <= 115:
        raise ValueError('invalid private Wi-Fi credential object')
    data = path.read_bytes()
    if (len(data) != status.st_size or data[:4] != b'DWFI' or data[4] != 1
            or data[5] not in (1, 2) or data[6:8] != b'US' or data[8] != 48
            or not 1 <= data[9] <= 32 or data[11] or data[18:20] != b'\0\0'
            or data[12] & 1 or len(data) != 20 + data[9] + data[10]
            or (data[5] == 1 and (not 8 <= data[10] <= 63 or b'\0' in data[20 + data[9]:]))
            or (data[5] == 2 and data[10] != 32)):
        raise ValueError('invalid private Wi-Fi credentials; only US/channel48 is supported')


def tool_links(tar_names, taken):
    """What the root needs to reach the tools on the disk: symbolic links, by the names six-run's PATH and the tools themselves look for, to
    what's there. `tar_names` are what's in the tool tars and `taken` what the root has already. With no disk, they lead nowhere and a
    tool is simply not installed."""
    links = {name: f'{TOOLS_PATH}/{name}' for name in TOOL_DIRECTORIES if name not in taken}
    for name in tar_names:
        if name.startswith('usr/bin/') and name.count('/') == 2 and name not in taken:
            links[name] = f'{TOOLS_PATH}/{name}'
    return links


def tool_library_path():
    """musl's own list of where libraries are, then the disk's. The root's copies come first, as its programs were tested with those."""
    return f'/lib\n/usr/local/lib\n/usr/lib\n{TOOLS_PATH}/usr/lib\n{TOOLS_PATH}/lib\n'.encode()


def network_driver_lines(args):
    wifi = getattr(args, 'wifi_credentials', None) is not None
    data = getattr(args, 'data', False)
    six = getattr(args, 'six', False)
    lines = ['channel disk', 'mount data /data'] if data else []
    if six:
        lines.append('channel files')
    lines += ['native usbd ' + ('@disk=block ' if data else '') + ('' if wifi else '@ethernet=ethernet ')
              + '@seat=seat %width=1280 %height=800']
    if data:
        lines.append('native fsd @disk=block @data=service ' + (f'@files=files %files-root={SOURCE_ON_DISK} %epoch=$boot-epoch ' if six else '') + '%writable=1')
    if wifi:
        lines.append('native deck-wifi @ethernet=ethernet '
                     '@module/rtw8822c_fw.bin=file/rtw8822c_fw.bin '
                     '@module/wifi.credentials=wifi/credentials '
                     '%wifi-mode=station %wifi-country=US %wifi-channel=48')
    return lines


def font_grants():
    return ' '.join(f'@module/{name}=file/{name}' for name in FONTS)


def session_check_line(geometry, values):
    return ('native-check oscar-sessioncheck 0 @display=display @+scanout=scanout @seat=input '
            '@module/oscar-session=session @module/oscar-terminal=terminal-image '
            '@module/oscar-windowd-gpu=windowd-gpu @module/unix-terminal-bridge=terminal-bridge '
            f'{font_grants()} {geometry} {values}')


def launcher_line(args, values):
    """The launcher and what it can start. It needs Mesa's environment for Quake, whose data is the player's own."""
    data = '%quake=/data/quake ' if getattr(args, 'data', False) else ''
    six = (f'@module/oscar-six=module/oscar-six @module/six-run=module/six-run @files=grant/oscar-six/files %source-path={SOURCE_PATH} '
           if getattr(args, 'six', False) else '')
    return f'native oscar-launcher @launch=windowd @module/oscar-quake=module/oscar-quake {six}{font_grants()} {data}{values}'


def check_observation_ms(args):
    # A cold8MiB Wi-Fi phase took46.8s in results/deck-20261104/boot113/host-proof/report.json.
    # Keep a finite window for the current ONET/SSH proof after desktop/PTY checks.
    return 120000 if getattr(args, 'wifi_credentials', None) is not None else 5000


def main():
    global OUT
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--firmware', type=Path, required=True, help='captured firmware directory')
    parser.add_argument('--host-key', type=Path, required=True, help='dedicated Dropbear host key')
    parser.add_argument('--authorized-key', type=Path, required=True, help='development SSH public key')
    parser.add_argument('--address', type=ipaddress.IPv4Interface, required=True, help='reserved NIC IPv4/prefix')
    parser.add_argument('--gateway', type=ipaddress.IPv4Address, required=True)
    parser.add_argument('--check', action='store_true', help='bounded presentation checks, then reboot')
    parser.add_argument('--data', action='store_true', help="mount the USB disk's ext4 partition at /data")
    parser.add_argument('--six', action='store_true', help='add Six, with its project and tools on the --data disk: see README.md')
    parser.add_argument('--wifi-credentials', type=Path, help='private prepacked US/channel48 DWFI file')
    parser.add_argument('--display-core', action='store_true', help='take over the display with Display Core')
    args = parser.parse_args()
    if args.six and (not args.data or args.check):
        parser.error('--six needs --data, and has no bounded check')
    if args.wifi_credentials:
        try:
            validate_wifi_credentials(args.wifi_credentials)
        except (OSError, ValueError) as error:
            parser.error(str(error))
        os.umask(0o077)
        OUT = ROOT / 'target/deck-desktop-wifi-private'
        if OUT.is_symlink():
            parser.error('private Wi-Fi output must not be a symlink')
        OUT.mkdir(parents=True, exist_ok=True, mode=0o700)
        OUT.chmod(0o700)
    for path in [args.host_key, args.authorized_key, *[args.firmware / f'vangogh_{n}.bin' for n in FW_NAMES]]:
        if not path.is_file():
            parser.error(f'Missing input: {path}')
    if args.gateway not in args.address.network:
        parser.error('gateway must be on the NIC subnet')
    if args.wifi_credentials and not (args.firmware / 'rtw8822c_fw.bin').is_file():
        parser.error(f'Missing Wi-Fi firmware: {args.firmware / "rtw8822c_fw.bin"}')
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
    subprocess.run(['sh', 'quake/build-musl.sh'], cwd=desktop, check=True)
    sysroot = subprocess.check_output(['rustc', '--print', 'sysroot'], text=True).strip()
    environment.update(CC=str(desktop / 'target/gpu-musl/tools/cc'),
        OSCAR_MUSL_SHARED=environment['DROSS_MUSL_LIBC'],
        OSCAR_MUSL_UNWIND=f'{sysroot}/lib/rustlib/x86_64-unknown-linux-musl/lib/self-contained/libunwind.a')
    subprocess.run(['sh', 'client/build.sh', str(OUT / 'client')], cwd=driver, env=environment, check=True)
    run(['zig', 'cc', '-target', 'x86_64-linux-musl', '-static', '-O2',
         ROOT / 'deck/logdump.c', '-o', OUT / 'logdump'])
    target = OUT / 'cargo'
    if args.wifi_credentials:
        subprocess.run(['cargo', 'build', '--release', '--features', 'native',
            '--target', 'x86_64-unknown-none', '--target-dir', str(OUT / 'wifi-cargo')],
            cwd=driver / 'wifi', check=True)
    run(['cargo', 'build', '-p', 'dross', '--features', 'unix', '--release',
         '--target', 'x86_64-unknown-none', '--target-dir', target])
    run(['cargo', 'build', '-p', 'init', '-p', 'pcid', '-p', 'usbd', '-p', 'deck-watchdog', '-p', 'dross-unixd', '-p', 'fsd',
         '--release', '--target', 'x86_64-unknown-none', '--target-dir', target])
    run(['cargo', 'build', '-p', 'deck-input', '-p', 'deck-power', '-p', 'acpid', '--features', 'native',
         '--release', '--target', 'x86_64-unknown-none', '--target-dir', target])
    run(['cargo', 'build', '--manifest-path', desktop / 'Cargo.toml', '-p', 'oscar-desktop-native',
         '--features', 'native', '--bins', '--release', '--target', 'x86_64-unknown-none'])
    run(['cargo', 'build', '--manifest-path', desktop / 'Cargo.toml', '-p', 'oscar-trash',
         '--features', 'app', '--bins', '--release', '--target', 'x86_64-unknown-none'])
    run(['cargo', 'build', '--manifest-path', desktop / 'Cargo.toml', '-p', 'oscar-launcher',
         '--features', 'native', '--bins', '--release', '--target', 'x86_64-unknown-none'])
    if args.six:
        run(['python3', ROOT / 'linux/selfhost/fetch.py'])
        run(['cargo', 'build', '--manifest-path', desktop / 'Cargo.toml', '-p', 'oscar-six',
             '--features', 'app', '--bin', 'oscar-six', '--release', '--target', 'x86_64-unknown-none'])
        run(['cargo', 'build', '--manifest-path', desktop / 'Cargo.toml', '-p', 'six-run', '--features', 'app', '--release',
             '--target', 'x86_64-unknown-linux-musl'], env=dict(os.environ, CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER='rust-lld',
             CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_RUSTFLAGS='-C link-self-contained=yes'))
    stage(args, mesa, target)


def stripped(path):
    """A program's bytes with no symbols, which only make the image bigger."""
    sysroot = Path(subprocess.check_output(['rustc', '--print', 'sysroot'], text=True).strip())
    objcopy = next(sysroot.glob('lib/rustlib/*/bin/llvm-objcopy'))
    copy = OUT / f'{path.name}.stripped'
    run([objcopy, '--strip-all', path, copy])
    return copy.read_bytes()


def stage(args, mesa, target):
    binaries = target / 'x86_64-unknown-none/release'
    desktop = ROOT / 'desktop'
    unix = ROOT / 'unix/target'
    gpu = desktop / 'target/gpu-musl/bin'
    busybox = unix / 'src/busybox-1.37.0'
    files = {name: (binaries / name).read_bytes() for name in ['init', 'pcid', 'usbd', 'deck-watchdog', 'deck-input', 'deck-power', 'acpid', 'unixd']}
    if args.data:
        files['fsd'] = (binaries / 'fsd').read_bytes()
    files['dross.elf'] = (binaries / 'dross').read_bytes()
    files['gpud'] = (ROOT.parent / 'driver/target/gpud-musl/bin/gpud').read_bytes()
    files['unix-netd'] = (unix / 'native/x86_64-unknown-none/release/unix-netd').read_bytes()
    files['unix-terminal-bridge'] = (unix / 'native/x86_64-unknown-linux-musl/release/unix-terminal-bridge').read_bytes()
    for name in ['oscar-session', 'oscar-terminal']:
        files[name] = (desktop / 'target/x86_64-unknown-none/release' / name).read_bytes()
    for name in ['oscar-windowd-gpu', 'oscar-scanoutcheck']:
        files[name] = (gpu / name).read_bytes()
    for name in FONTS:
        files[name] = (desktop / 'fonts' / name).read_bytes()
    if args.check:
        files['oscar-windowpowercheck'] = (gpu / 'oscar-windowpowercheck').read_bytes()
        files['oscar-sessioncheck'] = (desktop / 'target/x86_64-unknown-none/release/oscar-sessioncheck').read_bytes()
    else:
        files['oscar-launcher'] = (desktop / 'target/x86_64-unknown-none/release/oscar-launcher').read_bytes()
        files['oscar-quake'] = (desktop / 'target/quake-musl/bin/oscar-quake').read_bytes()
    if getattr(args, 'six', False):
        files['oscar-six'] = stripped(desktop / 'target/x86_64-unknown-none/release/oscar-six')
        files['six-run'] = stripped(desktop / 'target/x86_64-unknown-linux-musl/release/six-run')
    files['busybox'] = (busybox / 'busybox').read_bytes()
    wifi = getattr(args, 'wifi_credentials', None) is not None
    if wifi:
        files['deck-wifi'] = (OUT / 'wifi-cargo/x86_64-unknown-none/release/deck-wifi').read_bytes()
        files['rtw8822c_fw.bin'] = (args.firmware / 'rtw8822c_fw.bin').read_bytes()
        files['wifi.credentials'] = args.wifi_credentials.read_bytes()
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
        for name in ['oscar-vkcheck', 'oscar-vkshare', 'oscar-raycheck', 'oscar-dpmcheck']:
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
        if getattr(args, 'six', False):
            names = []
            for name in TOOL_TARS:
                with tarfile.open(ROOT / 'target/selfhost' / name) as tools:
                    names += tools.getnames()
            for name, target_path in tool_links(names, set(tar.getnames())).items():
                info = tarfile.TarInfo(name)
                info.type, info.linkname, info.mode = tarfile.SYMTYPE, target_path, 0o777
                tar.addfile(info)
            data('etc/ld-musl-x86_64.path', tool_library_path())
    files['rootfs.tar'] = rootfs.getvalue()
    graphics = dict(LD_LIBRARY_PATH='/usr/lib:/lib', LD_PRELOAD='/usr/lib/libgpud_drm.so',
        VK_DRIVER_FILES='/usr/share/vulkan/icd.d/radeon_icd.x86_64.json', GPUD_SOCKET='/tmp/gpud.sock')
    environment = ' '.join(f'{k}={v}' for k, v in graphics.items())
    values = ' '.join(f'%{k}={v}' for k, v in graphics.items())
    geometry = ('%width=$display-width %height=$display-height %stride=$display-stride '
                '%format=$display-format %offset=0 %rotation=90 %gpu-bus=4')
    conf = ['check-timeout 45000', 'channel acpi-ready']
    acpi_args = ['@acpi=firmware', '@acpi-ready=ready', '%stage=initialize', '%cpu=0', '%ecam=$ecam']
    for i, (address, size) in enumerate(ACPI_PORTS):
        conf.append(f'ioport acpi-port{i} {address:#x} {size:#x}')
        acpi_args.append(f'@acpi-port{i}=ports/{address:#x}/{size:#x}')
    for i, (address, size) in enumerate(ACPI_REGIONS):
        conf.append(f'physical acpi-region{i} {address:#x} {size:#x}')
        acpi_args.append(f'@acpi-region{i}=region/{address:#x}/{size:#x}')
    conf += ['native acpid ' + ' '.join(acpi_args),
             'require acpi-ready 15000 41435031000000000100000001000000']
    conf += [
        'physical watchdog 0xfed80000 4096',
        'physical touch-i2c 0xfedc3000 4096', 'physical touch-gpio 0xfed81000 4096',
        'ioport i8042 0x60 5',
        'physical ec-mmio 0xfe700000 4096',
        'channel seat 3', 'channel terminal',
        'channel scanout', 'channel ethernet', 'channel netready', 'netservice network',
        *network_driver_lines(args),
        'native usbd @seat=seat %controller=0x0404 %width=1280 %height=800',
        'native deck-power @i8042=i8042 @ec-mmio=ec-mmio',
        f'native unix-netd @ethernet=ethernet @network=service @netready=ready %ip={args.address.ip} '
            f'%prefix={args.address.network.prefixlen} %gateway={args.gateway}',
        'wait netready 15000',
        'native deck-input @touch-i2c=i2c @touch-gpio=gpio @seat=seat',
        f'start busybox env /usr/sbin/dropbear -F -s -r /etc/dropbear/hostkey -p {args.address.ip}:2222',
        *(['native deck-watchdog @watchdog=resource/physical %seconds=390'] if args.check else []),
        'start gpud @scanout=display serve --discovery /discovery.bin --socket /tmp/gpud.sock'
            + (' --display-core' if args.display_core else '')
            + ' 0000:04:00.0',
        'sleep 1500',
        f'check busybox 0 env {environment} /usr/bin/oscar-vkcheck --bus 4',
        f'check busybox 0 env {environment} /usr/bin/oscar-vkshare --bus 4',
        f'check busybox 0 env {environment} /usr/bin/oscar-raycheck --bus 4',
    ]
    if args.check:
        for fixture in ['oscar-scanoutcheck', 'oscar-windowpowercheck']:
            conf.append(f'check {fixture} 0 @display=display @+scanout=scanout '
                        f'@module/oscar-windowd-gpu=windowd-gpu {geometry} {values}')
        conf += [session_check_line(geometry, values), f'sleep {check_observation_ms(args)}', 'reboot']
    else:
        conf += ['native deck-watchdog @watchdog=resource/physical',
                 'start unix-terminal-bridge @terminal=terminal %columns=87 %rows=24',
                 'channel launch',
                 'native oscar-session @display=display @scanout=scanout @seat=input @terminal=terminal @launch=launcher '
                 '@module/oscar-windowd-gpu=module/oscar-windowd-gpu '
                 f'@module/oscar-terminal=module/oscar-terminal {font_grants()} %app=terminal '
                 f'%client-width=800 %client-height=500 {geometry} {values}',
                 launcher_line(args, values)]
    files.update({'init.conf': ('\n'.join(conf) + '\n').encode(), 'entropy.seed': os.urandom(32),
                  'watchdog.seconds': b'120\n', 'boot.trace': b'1\n'})
    (OUT / 'init.conf').write_bytes(files['init.conf'])
    shutil.copy2(ROOT / 'target/deck-mesa/manifest.json', OUT / 'mesa-manifest.json')
    package(files, target, OUT, private_names=('wifi.credentials',) if wifi else ())


if __name__ == '__main__':
    main()
