#!/usr/bin/env python3
"""Compose the full AArch64 application build with J413 drivers and external USB app storage."""
import argparse
import hashlib
import ipaddress
import io
import json
import os
from pathlib import Path
import re
import shutil
import struct
import subprocess
import sys
import tarfile
import uuid

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'rv64'))
from module import compact
from pack import pack, unpack
from root_modules import PREFIX, relocate, manifest as root_manifest, APPLE_SERVICES, WIFI_SERVICES, AOP_SERVICES, CAMERA_SERVICES, BOOT_UPDATE_SERVICES
from firmware import FIRMWARE_SHA256
sys.path.insert(0, str(ROOT / 'desktop/tools'))
import app_catalog
import desktop_graph


def startup(value):
    """Apps to start with the desktop, by their catalog IDs (desktop/oscar/catalog.toml); `chat` is Oscar's."""
    shipped = app_catalog.platform('hallow', {'browser'})
    allowed = {entry.id for entry in shipped.entries if entry.listed} | {'chat'}
    entries = value.split(',')
    if not entries or len(entries) != len(set(entries)) or not set(entries) <= allowed:
        raise argparse.ArgumentTypeError('Use unique application names separated by commas: ' + ', '.join(sorted(allowed)))
    return ','.join('oscar-chat-gui' if entry == 'chat' else entry for entry in entries)


CAMERA_CALIBRATION = '/usr/lib/dross/firmware/isp-imx558.dat'
PROTOCOL_VERSION = re.search(r'pub const VERSION: u16 = (\d+);', (ROOT / 'desktop/core/src/protocol.rs').read_text())[1]


def features_and_values(address, gateway, dns, start, filesystem_uuid=None, agx=False, browser=False, browser_url=None,
                        wifi=False, wifi_check=False, dcp=None, windowd_gpu=False, screenshot_port=None, audio=False,
                        vkcheck=False, observe=0, mic=False, mic_check=None, quake_demo=None, vulkan_driver=False,
                        wifi_netd='shared', soak_minutes=30, lid_suspend=True, mic_restart=False, camera=False,
                        camera_test=None, camera_check=None, camera_settings='', boot_update=False, tailscale=False,
                        writable_root=None, format_replace=None, bluetooth=False, bluetooth_check=False):
    """This builder's options as hallow's feature groups and values (desktop/oscar/platforms/hallow.toml)."""
    soak = wifi_check == 'soak'
    separate = wifi and wifi_netd == 'separate'
    chosen = {name for name, on in [
        ('wifi', wifi), ('wifi-shared', wifi and not separate), ('wifi-separate', separate), ('wifi-check', bool(wifi_check)),
        ('soak', soak), ('soak-shared', soak and not separate), ('audio', audio), ('mic', mic), ('mic-check', mic_check is not None),
        ('dcp', dcp is not None), ('dcp-scanout', windowd_gpu and dcp is not None), ('gpu', agx), ('vulkan-driver', vulkan_driver),
        ('vkcheck', vkcheck), ('gpu-session', windowd_gpu), ('vkcheck-driver', vkcheck and vulkan_driver), ('quake-demo', bool(quake_demo)),
        ('browser-url', bool(browser_url)), ('browser-start', bool(browser_url) and 'browser' in start.split(',')),
        ('screenshot', bool(screenshot_port)), ('no-lid-suspend', not lid_suspend), ('observe', bool(observe)),
        ('mic-restart', mic_restart and mic_check is not None), ('camera', camera), ('camera-test', not camera and camera_test is not None),
        ('camera-check', camera_check is not None), ('boot-update', boot_update), ('tailscale', tailscale),
        ('bluetooth', bluetooth), ('bluetooth-check', bluetooth and bluetooth_check)] if on}
    values = {'ip': address.ip, 'prefix': address.network.prefixlen, 'dns': dns,
              # The data disk by its label, or, for --format-data-disk, partition 2: this one boot makes a new filesystem
              # there (fsd's %format, over the one named by %replace), and fsd's %label would refuse the old one, which
              # has no DROSSDATA label. The same image's next boot finds its own filesystem there and formats nothing.
              'data_disk': (f'%partition=2 %format=1 %replace={format_replace}' if format_replace else '%label=DROSSDATA')
                           + (f' %uuid={filesystem_uuid}' if filesystem_uuid else ''),
              # The soak's HTTPS leaves by Wi-Fi: wired keeps its subnet (SSH, logs) but no default route.
              'via': '' if soak else f' %gateway={gateway}', 'wifi_check': wifi_check,
              'soak_minutes': f' %minutes={soak_minutes}' if soak else '',
              'soak_separate': ' @soaknet=native/network @soakresolver=native/resolver' if soak and separate else '',
              # It first measures the microphones itself, then a client does through the service.
              'mic_mode': f' %mode=check %ms={mic_check} %verbose=1'
                          if mic_check is not None else '', 'mic_ms': mic_check,
              'dcp': dcp or '', 'quake_demo': quake_demo, 'browser_url': browser_url, 'screenshot_port': screenshot_port,
              'observe_ms': observe * 1000, 'root_prefix': PREFIX, 'camera_settings': camera_settings or '',
              'camera_test': camera_test or '', 'camera_check': camera_check or '',
              # With writable storage the camera check can save a frame where programs keep their files.
              'camera_files': ',files:files' if writable_root else ''}
    return chosen, values


def carries(modules, program):
    """Whether the image has PROGRAM, as its own module or inside the launcher's programs pack (the AArch64 build packs them)."""
    pack = modules.get(desktop_graph.PROGRAMS_PACK)
    return program in modules or (pack is not None and program in desktop_graph.unpack(Path(pack).read_bytes()))


def configuration(base, address, gateway, dns, start, writable_root=None, filesystem_uuid=None, agx=False, browser_url=None,
                  wifi=False, wifi_check=False, dcp=None, windowd_gpu=False, screenshot_port=None, audio=False, vkcheck=False, observe=0,
                  mic=False, mic_check=None, mic_restart=False, quake=False, quake_demo=None, vulkan_driver=False, wifi_netd='shared', soak_minutes=30,
                  lid_suspend=True, tailscale=False, camera=False, camera_test=None, camera_check=None, camera_settings='',
                  boot_update=False, source_sha=None, read_only=False, format_replace=None, chosen_out=None,
                  bluetooth=False, bluetooth_check=False):
    """Hallow's init.conf: the one desktop graph (desktop/tools/desktop_graph.py) with this machine's devices. `base` is
    the AArch64 build's init.conf, read only for its browser grants and source; the graph is not edited from it. The
    features it chose are added to `chosen_out`, if given."""
    if (windowd_gpu or vkcheck or quake) and not agx:
        raise ValueError('--windowd-gpu, --vkcheck and --quake need the AGX owner')
    if writable_root not in (None, desktop_graph.FILES_ROOT):
        raise ValueError(f'the user\'s files are at {desktop_graph.FILES_ROOT} on every data disk')
    launcher = next((line for line in base.splitlines() if line.split()[1:2] == ['oscar-launcher']), '')
    # The browser's grants name it whether it comes as its own module or in the launcher's programs pack.
    browser = 'oscar-browser-window' in launcher
    extra = ' '.join(word for word in launcher.split() if word.startswith(('@module/tls-roots.pem=', '@module/NotoSans-', '%asset-', '%font-')))
    chosen, values = features_and_values(address, gateway, dns, start, filesystem_uuid, agx, browser, browser_url, wifi,
                                         wifi_check, dcp, windowd_gpu, screenshot_port, audio, vkcheck, observe, mic, mic_check,
                                         quake_demo, vulkan_driver, wifi_netd, soak_minutes, lid_suspend, mic_restart, camera,
                                         camera_test, camera_check, camera_settings, boot_update, tailscale, writable_root,
                                         format_replace, bluetooth, bluetooth_check)
    if chosen_out is not None:
        chosen_out.update(chosen)
    sha = source_sha or next((line.split('=', 1)[1] for line in base.splitlines() if 'DROSS_SOURCE_SHA=' in line), '0' * 40)
    return desktop_graph.init_conf('hallow', source_sha=sha, features=chosen, packs=True,
                                   inputs=({'agx'} if agx else set()) | ({'browser'} if browser else set()),
                                   values=values, start=start, tailscale=tailscale, launcher_extra=extra,
                                   read_only=read_only)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--inputs', type=Path, required=True, help='this checkout\'s completed aarch64/build-desktop.py output')
    parser.add_argument('--firmware', type=Path, required=True, help='J413 13.5 tpmtfw from apple/firmware.py')
    parser.add_argument('--address', type=ipaddress.IPv4Interface, required=True, help='wired development address and prefix')
    parser.add_argument('--gateway', type=ipaddress.IPv4Address, required=True)
    parser.add_argument('--dns', type=ipaddress.IPv4Address)
    parser.add_argument('--start', type=startup, default='terminal', help='application names, separated by commas')
    parser.add_argument('--filesystem-uuid', type=uuid.UUID, help='pin the data disk to this ext4 UUID as well as its DROSSDATA label')
    parser.add_argument('--writable-files-root', help='existing app directory within the data disk\'s filesystem')
    parser.add_argument('--browser-url', help='page Browser opens instead of a blank one, e.g. when started with --start')
    parser.add_argument('--agx', action='store_true', help='start the AGX owner; the launcher gets its GPU factory (Browser needs it)')
    parser.add_argument('--dcp', nargs='?', const='', metavar='SETTINGS',
                        help='start the internal display service (apple-dcpd); SETTINGS are its %%key=value options, '
                             'e.g. "%%scanout-ms=5000 %%brightness=300"')
    parser.add_argument('--windowd-gpu', type=Path, metavar='FILE',
                        help='compose on the GPU with this oscar-windowd-gpu (desktop/gpu/build-m2.py); needs --agx, '
                             'and with --dcp it draws into the DCP scanout surface')
    parser.add_argument('--observe', type=int, default=0, metavar='SECONDS',
                        help='keep the network and log up this long after the session ends, before the restart')
    parser.add_argument('--vulkan-driver', type=Path, metavar='FILE',
                        help='the Vulkan driver module (toolchain/vulkan-module/build.py --family honeykrisp), given to '
                             'GPU programs with their AGX connections; needs --agx')
    parser.add_argument('--vkcheck', type=Path, metavar='FILE',
                        help='run this oscar-vkcheck (desktop/gpu/build-m2.py) once the AGX owner starts; needs --agx')
    parser.add_argument('--quake', type=Path, metavar='FILE',
                        help='the launcher\'s Quake is this native oscar-quake (desktop/gpu/build-m2.py --quake) on the GPU, '
                             'with its data in the folder Quake of the user\'s files; needs --agx')
    parser.add_argument('--quake-demo', metavar='NAME', help='with --quake: Quake runs timedemo NAME when it starts')
    parser.add_argument('--no-bluetooth', action='store_true',
                        help='leave out Bluetooth, which comes with --wifi (the same chip): results/apple-m2/bluetooth/run-12')
    parser.add_argument('--bluetooth-check', action='store_true',
                        help='with --bluetooth: log one read of the Bluetooth control service, with a discovery')
    parser.add_argument('--bluetooth-firmware', type=Path, default=Path('/usr/share/firmware/bluetooth'),
                        help='directory with the BCM4387 Hokkaido Bluetooth firmware files (macOS keeps them here)')
    parser.add_argument('--camera', action='store_true', help='serve the built-in camera to programs with camera reach')
    parser.add_argument('--camera-settings', default='', metavar='SETTINGS',
                        help='with --camera: %%key=value options for the driver, e.g. "%%delay-ms=12000"')
    parser.add_argument('--camera-check', nargs='?', const='', metavar='SETTINGS',
                        help='with --camera: run camera-check against the service; SETTINGS are its %%key=value options, '
                             'e.g. "%%frames=60 %%mode=0"')
    parser.add_argument('--camera-test', metavar='SETTINGS',
                        help='instead of --camera: the driver captures by itself, logs frame statistics and exits; '
                             'SETTINGS are its %%key=value options, e.g. "%%frames=8 %%sessions=2 %%firmware-log=1"')
    parser.add_argument('--camera-daemon', type=Path, default=Path('/usr/sbin/appleh13camerad'),
                        help='macOS camera daemon holding the IMX558 calibration file (macOS keeps it here)')
    parser.add_argument('--wifi', action='store_true', help='bring up Wi-Fi and join a network saved on the device')
    parser.add_argument('--wifi-netd', choices=['shared', 'separate'], default='shared',
                        help='soak A/B: Wi-Fi as netd link 2 (standard) or in its own netd')
    parser.add_argument('--soak-minutes', type=int, default=30)
    parser.add_argument('--wifi-check', choices=['read', 'cycle', 'power', 'soak'],
                        help='with --wifi: log one read of the Wi-Fi control service, or cycle the radio and time the reconnect')
    parser.add_argument('--wifi-firmware', type=Path, default=Path('/usr/share/firmware/wifi/C-4387__s-C2'),
                        help='directory with the BCM4387 hokkaido firmware files (macOS keeps them here)')
    parser.add_argument('--audio', type=Path, metavar='SPEAKER_MODEL',
                        help='speaker audio: the dross-speaker-model ELF built per toolchain/speaker-safety')
    parser.add_argument('--mic', action='store_true',
                        help='start the internal microphones\' owner (apple-aop) and its capture service, for programs '
                             'whose apps.conf line has microphone reach')
    parser.add_argument('--mic-restart-check', action='store_true',
                        help='with --mic-check: also stop the always-on processor cleanly, start it again and measure once more')
    parser.add_argument('--mic-check', nargs='?', const=2000, type=int, metavar='MS',
                        help='with the microphone service: measure the internal microphones for MS ms (default 2000, at most '
                             '5000), directly and through the service; logs levels and a spectrum, keeps no audio')
    parser.add_argument('--format-data-disk', type=uuid.UUID, metavar='OLD_UUID',
                        help='this boot makes a new filesystem on the USB data disk with --filesystem-uuid, over the one '
                             'ext4 filesystem whose UUID is OLD_UUID (fsd %%replace; it checks and logs what it overwrites); '
                             'for a data disk its owner has given up. Needs --writable-files-root')
    parser.add_argument('--read-only-disk', action='store_true',
                        help='mount the USB data disk read-only and write nothing to it (no logd, no links, no Tailscale '
                             'state, no shipped programs): for a disk that must not change until it is understood')
    parser.add_argument('--tailscale', action='store_true',
                        help='run tailscaled (state in the writable files root\'s .tailscale; enroll once with tailscale up) '
                             'and give apps its SOCKS proxy, for tailnet-only servers; requires --writable-files-root')
    parser.add_argument('--boot-update', action='store_true',
                        help='serve the internal SSD\'s DROSSBOOT partition (only it) to boot-update, which installs a staged '
                             'boot image with the previous one kept as the rollback slot; nothing staged, it only reads')
    parser.add_argument('--no-lid-suspend', action='store_true',
                        help='closing the lid does nothing (for an image whose suspend is not yet qualified on hardware)')
    parser.add_argument('--screenshot-port', type=int, help='for tests: serve a PPM of the screen to each TCP connection on this port, after an optional "click X Y" '
                             'line; "open COMMAND" starts a program instead (desktop/native/src/bin/oscar-screenshot.rs)')
    parser.add_argument('--out', type=Path, default=ROOT / 'target/apple-m2-desktop')
    args = parser.parse_args()
    inputs, out = args.inputs.resolve(), args.out.resolve()
    if not inputs.is_relative_to(ROOT / 'target') or not out.is_relative_to(ROOT / 'target'):
        parser.error('Inputs and output must be under this checkout\'s target/.')
    if args.browser_url and not re.fullmatch(r'https?://\S{1,2000}', args.browser_url):
        parser.error('--browser-url takes an absolute http(s) URL without spaces')
    # Bluetooth is the Wi-Fi chip's second function: part of the standard image whenever Wi-Fi is.
    args.bluetooth = args.wifi and not args.no_bluetooth
    if args.bluetooth_check and not args.bluetooth:
        parser.error('--bluetooth-check needs Wi-Fi (Bluetooth comes with it) and no --no-bluetooth.')
    if args.quake_demo and (not args.quake or not re.fullmatch(r'[A-Za-z0-9_]{1,32}', args.quake_demo)):
        parser.error('--quake-demo takes a demo name and needs --quake')
    if (args.windowd_gpu or args.vkcheck or args.quake or args.vulkan_driver) and not args.agx:
        parser.error('--windowd-gpu, --vkcheck, --quake and --vulkan-driver need --agx: they render through the AGX owner.')
    if (args.windowd_gpu or args.vkcheck or args.quake) and not args.vulkan_driver:
        parser.error('--windowd-gpu, --vkcheck and --quake need --vulkan-driver: they load the driver the platform grants.')
    if args.mic_restart_check and args.mic_check is None:
        parser.error('--mic-restart-check needs --mic-check')
    if args.mic_check is not None and not 100 <= args.mic_check <= 5000:
        parser.error('--mic-check takes 100 to 5000 ms')
    if args.camera and args.camera_test is not None or args.camera_check is not None and not args.camera:
        parser.error('--camera-test replaces --camera; --camera-check needs --camera.')
    if args.gateway not in args.address.network:
        parser.error('Gateway must be on the selected wired subnet.')
    if args.writable_files_root is not None:
        parts = args.writable_files_root.split('/')[1:]
        if (not args.writable_files_root.startswith('/') or not parts
                or any(not re.fullmatch(r'[A-Za-z0-9._-]+', part) or part in {'.', '..'} for part in parts)):
            parser.error('Writable storage needs an absolute directory below the filesystem root.')
    if args.format_data_disk and (args.writable_files_root is None or args.read_only_disk or not args.filesystem_uuid):
        parser.error('--format-data-disk writes the disk: it needs --writable-files-root, the new --filesystem-uuid and no --read-only-disk.')
    if hashlib.sha256(args.firmware.read_bytes()).hexdigest() != FIRMWARE_SHA256:
        parser.error('Firmware differs from the validated J413 13.5 cohort.')
    manifest = json.loads((inputs / 'manifest.json').read_text())
    source = inputs / 'desktop.bundle'
    if manifest.get('platform', 'hallow') != 'hallow':
        parser.error('Base desktop was built for another platform\'s apps: build it with aarch64/build-desktop.py --platform hallow.')
    if manifest['architecture'] != 'aarch64' or hashlib.sha256(source.read_bytes()).hexdigest() != manifest['files']['desktop.bundle']['sha256']:
        parser.error('Base desktop bundle does not match its AArch64 manifest.')
    data = source.read_bytes()
    if data[:8] != b'DROSSRV1':
        parser.error('Invalid base module bundle.')
    entries = unpack(data)
    modules = {}
    out.mkdir(parents=True, exist_ok=True)
    directory = out / 'modules'
    directory.mkdir(exist_ok=True)
    for name, payload in entries.items():
        if name in ['init.conf', 'entropy.seed', 'boot-epoch', 'virtiod']:
            continue
        if payload[:4] == b'\x7fELF':
            if payload[:6] != b'\x7fELF\x02\x01' or struct.unpack_from('<H', payload, 18)[0] != 183:
                parser.error(f'{name}: expected AArch64 ELF')
            # QuakeGL uses the Unix dynamic interpreter and is already stripped; preserve it unchanged.
            if struct.unpack_from('<H', payload, 16)[0] == 2:
                payload = compact(payload)
        elif name == desktop_graph.PROGRAMS_PACK:
            # The launcher's programs come packed from the AArch64 build: compact each executable in it as above.
            payload = desktop_graph.pack({program: compact(body) if body[:6] == b'\x7fELF\x02\x01'
                                          and struct.unpack_from('<HH', body, 16) == (2, 183) else body
                                          for program, body in desktop_graph.unpack(payload).items()})
        target = directory / name
        target.write_bytes(payload)
        modules[name] = target
    native = ROOT / 'target/aarch64-unknown-none/release'
    services = (['init', 'apple-usbd', 'apple-smc', 'apple-mtp', 'apple-watchdog', 'powerd'] + (['apple-agxd'] if args.agx else [])
                + (['apple-pmgr'] if args.wifi or args.audio else []) + (['apple-dcpd'] if args.dcp is not None else [])
                + (['apple-isp'] if args.camera or args.camera_test is not None else [])
                + (['apple-ans'] if args.boot_update else []))
    subprocess.run(['cargo', 'build', '--locked', '--release', '--target', 'aarch64-unknown-none',
                    '--config', 'profile.release.debug=0', *[a for name in services for a in ('-p', name)]],
                   cwd=ROOT, check=True)
    if args.wifi:
        build = ['cargo', 'build', '--locked', '--release', '--target', 'aarch64-unknown-none', '--config', 'profile.release.debug=0']
        subprocess.run(build + ['-p', 'pcid', '--bin', 'apple-pcie-link'], cwd=ROOT, check=True)
        # Separate workspaces: build into this checkout's target/ like the rest.
        separate = build + ['--target-dir', str(ROOT / 'target')]
        subprocess.run(separate + ['--manifest-path', 'user/apple-pinctrl/Cargo.toml', '--bin', 'apple-pinctrl', '--features', 'native'],
                       cwd=ROOT, check=True)
        subprocess.run(separate + ['--manifest-path', 'user/apple-audio/tools/cutoff-low-check/native/Cargo.toml',
                                   '--bin', 'apple-audio-cutoff-low-check'], cwd=ROOT, check=True)
        services += ['apple-pcie-link', 'apple-pinctrl', 'apple-audio-cutoff-low-check']
        if args.bluetooth:
            subprocess.run(build + ['-p', 'apple-bluetoothd'], cwd=ROOT, check=True)
            services.append('apple-bluetoothd')
        if args.bluetooth_check:
            subprocess.run(build + ['-p', 'oscar-bluetooth-control', '--features', 'native', '--bin', 'bluetooth-control-check'],
                           cwd=ROOT, check=True)
            services.append('bluetooth-control-check')
        if args.wifi_check:
            subprocess.run(build + ['-p', 'oscar-wifi-control', '--features', 'native', '--bin', 'wifi-control-check'],
                           cwd=ROOT, check=True)
            services.append('wifi-control-check')
        if args.wifi_check == 'soak':
            tools = ROOT / 'desktop/tools'
            subprocess.run(build + ['--manifest-path', 'desktop/Cargo.toml', '--target-dir', str(ROOT / 'desktop/target'),
                                    '-p', 'oscar-tls', '--features', 'check', '--bin', 'tls-download-check'], cwd=ROOT, check=True,
                           env=dict(os.environ, CC_aarch64_unknown_none=str(tools / 'cc-native-aarch64'),
                                    AR_aarch64_unknown_none=str(tools / 'ar-native')))
            target = directory / 'tls-download-check'
            target.write_bytes(compact((ROOT / 'desktop/target/aarch64-unknown-none/release/tls-download-check').read_bytes()))
            modules['tls-download-check'] = target
            # proof.ovh.net's roots (ISRG Root X1/X2).
            target = directory / 'tls-roots.pem'
            target.write_bytes((ROOT / 'desktop/webb3/ca/roots.pem').read_bytes())
            modules['tls-roots.pem'] = target
    if args.audio:
        subprocess.run(['cargo', 'build', '--locked', '--release', '--target', 'aarch64-unknown-none',
                        '--config', 'profile.release.debug=0', '-p', 'apple-audio', '--features', 'native,feedback-native',
                        '--bin', 'apple-audio'], cwd=ROOT, check=True)
        services.append('apple-audio')
    if args.boot_update:
        subprocess.run(['cargo', 'build', '--locked', '--release', '--target', 'aarch64-unknown-none', '--config',
                        'profile.release.debug=0', '-p', 'boot-slots', '--features', 'native', '--bin', 'boot-update'],
                       cwd=ROOT, check=True)
        services.append('boot-update')
    mic = args.mic or args.mic_check is not None
    # The graph's options, and the features it chooses from them: a system disk keeps Tailscale's state, else the
    # writable data disk must.
    options = dict(address=args.address, gateway=args.gateway, dns=args.dns or args.gateway, start=args.start,
                   writable_root=args.writable_files_root, filesystem_uuid=args.filesystem_uuid, agx=args.agx,
                   browser_url=args.browser_url, wifi=args.wifi, wifi_check=args.wifi_check, dcp=args.dcp,
                   windowd_gpu=bool(args.windowd_gpu), screenshot_port=args.screenshot_port, audio=bool(args.audio),
                   vkcheck=bool(args.vkcheck), observe=args.observe, mic=mic, mic_check=args.mic_check,
                   mic_restart=args.mic_restart_check, quake=bool(args.quake), quake_demo=args.quake_demo,
                   vulkan_driver=bool(args.vulkan_driver), wifi_netd=args.wifi_netd, soak_minutes=args.soak_minutes,
                   lid_suspend=not args.no_lid_suspend, tailscale=args.tailscale, camera=args.camera,
                   camera_test=args.camera_test, camera_check=args.camera_check, camera_settings=args.camera_settings,
                   boot_update=args.boot_update, read_only=args.read_only_disk,
                   format_replace=str(args.format_data_disk) if args.format_data_disk else None,
                   bluetooth=args.bluetooth, bluetooth_check=args.bluetooth_check)
    chosen = set()
    base_conf = (inputs / 'init.conf').read_text()
    rendered = configuration(base_conf, chosen_out=chosen, **options)
    # The internal SSD's owner comes with any feature that serves it (system-disk, which wifi and boot-update both
    # require), not only with --boot-update: an image without it never mounts /system (#279).
    if any(line.split()[:2] == ['service', 'apple-ans'] for line in rendered.splitlines()) and 'apple-ans' not in services:
        subprocess.run(['cargo', 'build', '--locked', '--release', '--target', 'aarch64-unknown-none',
                        '--config', 'profile.release.debug=0', '-p', 'apple-ans'], cwd=ROOT, check=True)
        services.append('apple-ans')
    tailscale_state = desktop_graph.tailscale_state('hallow', chosen)
    if args.tailscale and tailscale_state == desktop_graph.TAILSCALE_STATE and (args.writable_files_root is None or args.read_only_disk):
        parser.error('--tailscale keeps the node\'s identity on the data disk here: add --writable-files-root, or a system disk (--wifi or --boot-update).')
    if mic:
        subprocess.run(['cargo', 'build', '--locked', '--release', '--target', 'aarch64-unknown-none',
                        '--config', 'profile.release.debug=0', '-p', 'apple-aop', '--features', 'native', '--bins'],
                       cwd=ROOT, check=True)
        services += ['apple-aop'] + (['mic-service-check'] if args.mic_check is not None else [])
    for name in services:
        target = directory / name
        target.write_bytes(compact((native / name).read_bytes()))
        modules[name] = target
    if args.audio:
        target = directory / 'dross-speaker-model'
        target.write_bytes(compact(args.audio.read_bytes()))
        modules['dross-speaker-model'] = target
    if args.quake:
        modules.pop('oscar-quakegl', None)
        # The catalog's list for an image with the AGX owner: Quake is the native one (desktop/oscar/catalog.toml).
        listing = out / 'apps.conf'
        listing.write_bytes(app_catalog.apps_conf('hallow', {'agx'} | ({'browser'} if carries(modules, 'oscar-browser-window') else set())))
        modules['apps.conf'] = listing
    for option, name in [(args.windowd_gpu, 'oscar-windowd-gpu'), (args.vkcheck, 'oscar-vkcheck'), (args.quake, 'oscar-quake')]:
        if not option:
            continue
        payload = option.read_bytes()
        if payload[:6] != b'\x7fELF\x02\x01' or struct.unpack_from('<HH', payload, 16) != (2, 183):
            parser.error(f'{name}: expected a static AArch64 executable')
        target = directory / name
        target.write_bytes(compact(payload))
        modules[name] = target
    if args.vulkan_driver:
        payload = args.vulkan_driver.read_bytes()
        if payload[:6] != b'\x7fELF\x02\x01' or struct.unpack_from('<HH', payload, 16) != (3, 183):
            parser.error('--vulkan-driver: expected an AArch64 driver module (ET_DYN)')
        target = directory / 'vulkan-honeykrisp'
        target.write_bytes(payload)
        modules['vulkan-honeykrisp'] = target
    if args.screenshot_port:
        subprocess.run(['cargo', 'build', '--locked', '--manifest-path', 'desktop/Cargo.toml', '--release', '--target', 'aarch64-unknown-none',
                        '-p', 'oscar-desktop-native', '--features', 'native', '--bin', 'oscar-screenshot'], cwd=ROOT, check=True)
        target = directory / 'oscar-screenshot'
        target.write_bytes(compact((ROOT / 'desktop/target/aarch64-unknown-none/release/oscar-screenshot').read_bytes()))
        modules['oscar-screenshot'] = target
    if args.wifi:
        sys.path.insert(0, str(ROOT / 'aarch64/apple'))
        from wifi_firmware import module as wifi_module
        wifi_firmware, _ = wifi_module(args.wifi_firmware)
    bluetooth_record = None
    if args.bluetooth:
        sys.path.insert(0, str(ROOT / 'aarch64/apple'))
        from bluetooth_firmware import module as bluetooth_module
        bluetooth_firmware, bluetooth_record = bluetooth_module(args.bluetooth_firmware)
    camera_record = None
    if args.camera_check is not None:
        subprocess.run(['cargo', 'build', '--locked', '--release', '--target', 'aarch64-unknown-none', '--config', 'profile.release.debug=0',
                        '-p', 'oscar-camera', '--features', 'native', '--bin', 'camera-check'], cwd=ROOT, check=True)
        target = directory / 'camera-check'
        target.write_bytes(compact((native / 'camera-check').read_bytes()))
        modules['camera-check'] = target
    if args.camera or args.camera_test is not None:
        sys.path.insert(0, str(ROOT / 'aarch64/apple'))
        from camera_calibration import calibration
        camera_calibration, camera_record = calibration(args.camera_daemon)
    # A nonblocking snapshot is also usable from SSH after windowd owns the screen; logd keeps the log on the disk.
    subprocess.run([str(ROOT / 'unix/cc'), '-O2', '-static', str(ROOT / 'unix/probe/kmsg.c'), '-o', str(out / 'kmsg')],
                   env=dict(os.environ, DROSS_LINUX_ARCH='aarch64'), check=True)
    tools = {'usr/bin/kmsg': out / 'kmsg', **desktop_graph.unix_tools('aarch64', out)}
    if mic:
        # The shell's microphone meter: it opens /dev/microphone, which asks the user.
        meter = out / 'mic-level'
        subprocess.run([str(ROOT / 'unix/cc'), '-O2', '-static', str(ROOT / 'unix/probe/mic-level.c'), '-o', str(meter), '-lm'],
                       env=dict(os.environ, DROSS_LINUX_ARCH='aarch64'), check=True)
    if args.bluetooth:
        # The shell's Bluetooth search: it opens /dev/bluetooth, which asks the user, and prints counts only.
        scan = out / 'bluetooth-scan'
        subprocess.run([str(ROOT / 'unix/cc'), '-O2', '-static', str(ROOT / 'unix/probe/bluetooth-scan.c'), '-o', str(scan)],
                       env=dict(os.environ, DROSS_LINUX_ARCH='aarch64'), check=True)
        tools['usr/bin/bluetooth-scan'] = scan
    # What this machine is, for ship.py: hallow, with the inputs its image has (the AGX owner gives native Quake).
    inputs_given = ({'agx'} if args.agx else set()) | ({'browser'} if carries(modules, 'oscar-browser-window') else set())
    identity = desktop_graph.record('hallow', inputs_given)
    root = io.BytesIO()
    with tarfile.open(modules['rootfs.tar']) as old, tarfile.open(fileobj=root, mode='w', format=tarfile.USTAR_FORMAT) as new:
        for member in old:
            if member.name.removeprefix('./') not in ('etc/dross-platform', 'var/lib/tailscale'):
                new.addfile(member, old.extractfile(member) if member.isfile() else None)
        entry = tarfile.TarInfo('etc/dross-platform')
        entry.mode, entry.size = 0o644, len(identity)
        new.addfile(entry, io.BytesIO(identity))
        # Where tailscaled keeps the node's keys on this image (desktop_graph.tailscale_state).
        entry = tarfile.TarInfo('var/lib/tailscale')
        entry.type, entry.linkname, entry.mode = tarfile.SYMTYPE, tailscale_state, 0o777
        new.addfile(entry)
    modules['rootfs.tar'].write_bytes(root.getvalue())
    with tarfile.open(modules['rootfs.tar'], 'a', format=tarfile.USTAR_FORMAT) as archive:
        for name, path in tools.items():
            archive.add(path, arcname=name)
        if mic:
            archive.add(meter, arcname='usr/bin/mic-level')
        resolv = f'nameserver {args.dns or args.gateway}\noptions timeout:2 attempts:2\n'.encode()
        entry = tarfile.TarInfo('etc/resolv.conf')
        entry.mode, entry.size = 0o644, len(resolv)
        archive.addfile(entry, io.BytesIO(resolv))
        if args.wifi:
            entry = tarfile.TarInfo('usr/lib/dross/firmware/wifi-4387.bin')
            entry.mode, entry.size = 0o444, len(wifi_firmware)
            archive.addfile(entry, io.BytesIO(wifi_firmware))
        if camera_record:
            # The ISP firmware's sensor calibration, read by apple-isp at init's `@/usr/lib/...=calibration`.
            entry = tarfile.TarInfo(CAMERA_CALIBRATION[1:])
            entry.mode, entry.size = 0o444, len(camera_calibration)
            archive.addfile(entry, io.BytesIO(camera_calibration))
        if args.bluetooth:
            entry = tarfile.TarInfo('usr/lib/dross/firmware/bluetooth-4387.bin')
            entry.mode, entry.size = 0o444, len(bluetooth_firmware)
            archive.addfile(entry, io.BytesIO(bluetooth_firmware))
    conf = out / 'init.conf'
    conf.write_text(configuration(base_conf, source_sha=manifest['source_sha'], **options))
    modules.update({'init.conf': conf, 'tpmtfw-j413.bin': args.firmware.resolve()})
    # The launcher's programs (this image's own among them) as one pack, in place of a module each. The fonts are one
    # pack in the root (aarch64/build-desktop.py).
    packed = desktop_graph.launcher_packs('hallow', modules, inputs_given)
    name = desktop_graph.PROGRAMS_PACK
    (out / name).write_bytes(packed[name])
    packed[name] = out / name
    modules = packed
    # Keep the loader ABI fixed: late services load through the existing immutable Unix root.
    root_records = root_manifest({name: path.read_bytes() for name, path in modules.items()})
    relocated, text = relocate({name: path.read_bytes() for name, path in modules.items()}, conf.read_text(),
                               APPLE_SERVICES + tuple(n for n in WIFI_SERVICES + AOP_SERVICES + CAMERA_SERVICES + BOOT_UPDATE_SERVICES
                                                      if n in modules))
    conf.write_text(text)
    for name in list(modules):
        if name not in relocated:
            del modules[name]
    modules['rootfs.tar'].write_bytes(relocated['rootfs.tar'])
    pack(out / 'desktop.bundle', sorted(modules.items()), include_entropy=False)
    shutil.copyfile(ROOT / 'target/dross-aarch64.Image', out / 'kernel.Image')
    provenance = {
        'source': subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=ROOT, text=True).strip(),
        'dirty': bool(subprocess.check_output(['git', 'status', '--porcelain'], cwd=ROOT, text=True)),
        'application_source': manifest['source_sha'], 'board': 'apple,j413',
        'usb_label': None if args.format_data_disk else 'DROSSDATA', 'usb_partition': 2 if args.format_data_disk else None,
        'usb_writable': bool(args.writable_files_root), 'usb_files_root': args.writable_files_root or '/',
        'usb_filesystem_uuid': str(args.filesystem_uuid) if args.filesystem_uuid else None,
        'usb_format_replacing': str(args.format_data_disk) if args.format_data_disk else None,
        'network': str(args.address), 'start': args.start, 'agx': args.agx, 'mic': mic, 'mic_check': args.mic_check, 'browser_url': args.browser_url, 'dcp': args.dcp,
        'bluetooth_firmware': bluetooth_record,
        'camera': args.camera, 'camera_test': args.camera_test, 'camera_check': args.camera_check,
        'camera_calibration': camera_record,
        'windowd_gpu': hashlib.sha256(args.windowd_gpu.read_bytes()).hexdigest() if args.windowd_gpu else None,
        'quake': hashlib.sha256(args.quake.read_bytes()).hexdigest() if args.quake else None,
        'root_services': root_records,
        'modules': {name: {'bytes': path.stat().st_size, 'sha256': hashlib.sha256(path.read_bytes()).hexdigest()}
                    for name, path in modules.items()},
        'files': {name: {'bytes': (out / name).stat().st_size, 'sha256': hashlib.sha256((out / name).read_bytes()).hexdigest()}
                  for name in ['kernel.Image', 'desktop.bundle']},
    }
    (out / 'manifest.json').write_text(json.dumps(provenance, indent=2) + '\n')
    print(out)


if __name__ == '__main__':
    main()
