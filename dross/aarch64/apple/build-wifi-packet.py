#!/usr/bin/env python3
"""Build the J413 Wi-Fi bring-up packet: kernel.Image, desktop.bundle, init.conf.

The bundle is the wired-recovery cohort (USB Ethernet, SSH, kmsg) plus
`apple-pcie-link %mode=wifi` and a firmware module made from the BCM4387
hokkaido files and the loader's private MAC/calibration capture.

  python3 dross/aarch64/apple/build-wifi-packet.py --out target/wifi-packet-N \\
      --cache target/wifi-cache --private RESULTS/wifi-otp/boot-data-1

`--cache` holds rootfs.tar and tpmtfw-j413.bin (hash-checked). The output
directory is the `--inputs` of capture-network.py / wifi-capture.py.
"""
import argparse
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import struct
import subprocess
import sys

sys.dont_write_bytecode = True
HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
FIRMWARE = Path('/usr/share/firmware/wifi/C-4387__s-C2')
WIFI = ('native apple-pcie-link %mode=wifi @hardware/apple-pcie-link=hardware @hardware/apple-pcie-dma=dma '
        '@pmgrwifi=pmgr @pinctrlreset=pinctrl @smcradio=radio @module/wifi-4387.bin=firmware')
FLAGS = '-C link-arg=-zmax-page-size=4096'
WIFI_NET = ('native unix-netd @wifiethernet=ethernet @wifinetservice=service @wifinetready=ready '
            '@wifinetadmin=services @wifiresolver=native/resolver %dns-server=1.1.1.1 %dhcp=1')
WIFI_BROKER = 'broker @wifinetadmin=admin/wifi @wifiview=view/wifitest %rules/wifitest=net/connect:network'
BLUETOOTH_SERVICE = ('service apple-bluetoothd @resource/apple-bluetooth-cfg=cfg @resource/apple-bluetooth-bar2=bar2 '
                     '@resource/apple-bluetooth-bar0=bar0 @resource/apple-bluetooth-data=data @btowner=owner '
                     '@module/bluetooth-4387.bin=firmware @btadmin=services')
BLUETOOTH_BROKER = 'broker @btadmin=admin/bluetooth @btview=view/btcheck %rules/btcheck=bluetooth/control:bluetooth'
CHECKS = {
    'http': 'native wifi-http-check @wifiview=view @wifiresolver=resolver',
    # 1 KiB to time the handshake, then three 10 MB downloads (speed.cloudflare.com refuses over 10 MiB).
    'tls': ('native tls-download-check @wifiview=view @wifiresolver=resolver @module/tls-roots.pem=ca '
            '%epoch=$boot-epoch %bytes=10000000 %rounds=3'),
}
TLS_ROOTS = ROOT / 'dross/desktop/lichess/ca/roots.pem'  # GTS Root R4, speed.cloudflare.com's root


def sha(path):
    with Path(path).open('rb') as f:
        return hashlib.file_digest(f, 'sha256').hexdigest()


def load(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def firmware_module(source, private, credentials=None):
    extra = {5: (private / 'wifi-calibration-msf.bin').read_bytes(), 6: (private / 'mac-address-wifi0.bin').read_bytes()}
    if len(extra[6]) != 6 or extra[6][0] & 1:
        raise ValueError('private MAC must be one unicast address')
    if credentials:
        c = json.loads(Path(credentials).read_text())
        if c.get('security', 'wpa2') not in ('wpa2', 'wpa3', 'open') or '\n' in c['ssid'] + c.get('password', ''):
            raise ValueError('credentials need ssid, password and security wpa2|wpa3|open')
        extra[7] = (c['ssid'] + '\n' + c.get('password', '') + '\n' + c.get('security', 'wpa2') + '\n').encode()
    return load('wifi_firmware_module', HERE / 'wifi_firmware.py').module(source, extra)


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument('--out', type=Path, required=True)
    ap.add_argument('--cache', type=Path, required=True)
    ap.add_argument('--private', type=Path, required=True, help='loader capture with mac-address-wifi0.bin')
    ap.add_argument('--firmware', type=Path, default=FIRMWARE)
    ap.add_argument('--credentials', type=Path, help='JSON {ssid, password, security}; joins and runs a DHCP netd on Wi-Fi')
    ap.add_argument('--bluetooth', action='store_true',
                    help='also bring up Bluetooth, with the Hokkaido firmware from --bluetooth-firmware')
    ap.add_argument('--bluetooth-msi', action='store_true',
                    help='bring-up diagnostic: Bluetooth enables one MSI vector before its first BAR2 read')
    ap.add_argument('--bluetooth-no-flr', action='store_true',
                    help='bring-up diagnostic: Bluetooth skips its function-level reset')
    ap.add_argument('--bluetooth-firmware', type=Path, default=Path('/usr/share/firmware/bluetooth'))
    ap.add_argument('--check', choices=CHECKS, default='http',
                    help='with --credentials: DNS and HTTP to example.com, or measured HTTPS downloads')
    a = ap.parse_args()
    out, cache = a.out.resolve(), a.cache.resolve()
    if not out.is_relative_to(ROOT / 'target') or out.exists():
        ap.error('--out must be a new directory under target/')
    recipe = load('wifi_recipe', HERE / 'prepare-native-driver-cohorts.py')
    for name, wanted in recipe.BASE_DATA.items():
        if sha(cache / name) != wanted:
            ap.error(f'{name} in --cache does not match the accepted base data')
    out.mkdir(parents=True)
    work = ROOT / 'target/wifi-build'  # Cargo target directories, reused across packets
    log = out / 'build.log'

    def run(command, cwd=ROOT / 'dross', extra=None):
        env = {k: v for k, v in os.environ.items()
               if k not in ('RUSTFLAGS', 'CARGO_ENCODED_RUSTFLAGS', 'DROSS_A64_INIT', 'DROSS_A64_BUNDLE')}
        env.update(extra or {})
        with log.open('a') as f:
            f.write('$ ' + ' '.join(map(str, command)) + '\n')
            f.flush()
            subprocess.run(list(map(str, command)), cwd=cwd, env=env, stdout=f, stderr=subprocess.STDOUT, check=True)

    common = ['cargo', 'build', '--locked', '--release', '--config', 'profile.release.debug=0',
              '--target', 'aarch64-unknown-none']
    actors = work / 'actors'
    command = common + ['--target-dir', actors]
    for package, name in [('init', 'init'), ('dross-unixd', 'unixd'), ('fsd', 'fsd'),
                          ('dross-serviced', 'serviced'), ('apple-watchdog', 'apple-watchdog'),
                          ('apple-usbd', 'apple-usbd'), ('apple-mtp', 'apple-mtp'),
                          ('apple-pmgr', 'apple-pmgr'), ('apple-smc', 'apple-smc'),
                          ('pcid', 'apple-pcie-link'), ('powerd', 'powerd')]:
        command += ['-p', package, '--bin', name]
    run(command, extra={'RUSTFLAGS': FLAGS})
    for name, manifest, features in [
            ('apple-pinctrl', 'user/apple-pinctrl/Cargo.toml', ['native']),
            ('apple-audio-cutoff-low-check', 'user/apple-audio/tools/cutoff-low-check/native/Cargo.toml', [])]:
        command = common + ['--target-dir', actors, '--manifest-path', ROOT / 'dross' / manifest, '--bin', name]
        if features:
            command += ['--features', ','.join(features)]
        run(command, extra={'RUSTFLAGS': FLAGS})
    net = work / 'net'
    run(common + ['--target-dir', net, '-p', 'oscar-netd', '--bin', 'unix-netd', '--bin', 'wifi-http-check'],
        cwd=ROOT / 'dross/netstack3')
    desktop = work / 'desktop'
    tls = a.credentials and a.check == 'tls'
    if tls:
        tools = ROOT / 'dross/desktop/tools'
        run(common + ['--target-dir', desktop, '-p', 'oscar-tls', '--features', 'check', '--bin', 'tls-download-check'],
            cwd=ROOT / 'dross/desktop', extra={'CC_aarch64_unknown_none': str(tools / 'cc-native-aarch64'),
                                               'AR_aarch64_unknown_none': str(tools / 'ar-native')})
    compact = load('wifi_compact', ROOT / 'dross/rv64/module.py').compact
    modules = out / 'modules'
    modules.mkdir()
    check = {'http': 'wifi-http-check', 'tls': 'tls-download-check'}[a.check]
    names = (*recipe.COMMON, 'apple-pcie-link', 'powerd', *((check,) if a.credentials else ()))
    for name in names:
        tree = net if name in ('unix-netd', 'wifi-http-check') else desktop if name == 'tls-download-check' else actors
        raw = tree / 'aarch64-unknown-none/release' / name
        (modules / name).write_bytes(compact(raw.read_bytes()))
    kernel = work / 'kernel'
    run(['cargo', 'build', '--locked', '--release', '--config', 'profile.release.debug=0',
         '--target', 'aarch64-unknown-none-softfloat', '--target-dir', kernel, '-p', 'dross'],
        extra={'DROSS_A64_INIT': str(modules / 'init'), 'RUSTFLAGS': FLAGS})
    run(['python3', '-B', ROOT / 'dross/aarch64/image.py',
         kernel / 'aarch64-unknown-none-softfloat/release/dross', out / 'kernel.Image'])

    module, firmware = firmware_module(a.firmware, a.private.resolve(), a.credentials)
    (modules / 'wifi-4387.bin').write_bytes(module)
    base = recipe._configuration('wifi-deny', recipe.LOW_SOURCE.read_text())
    # The Wi-Fi run needs no external disk: drop fsd so a changed or absent
    # USB disk cannot stop the boot at `require fsready`.
    base = '\n'.join(l for l in base.splitlines()
                     if not l.startswith(('native fsd ', 'require fsready ', 'wait fsready ', 'mount root '))) + '\n'
    owner = WIFI + (' @wifiethernet=ethernet' if a.credentials else '')
    bluetooth = None
    if a.bluetooth:
        blob, bluetooth = load('bluetooth_firmware_module', HERE / 'bluetooth_firmware.py').module(a.bluetooth_firmware)
        (modules / 'bluetooth-4387.bin').write_bytes(blob)
        owner += ' @btowner=bluetooth'
        run(common + ['--target-dir', actors, '-p', 'oscar-bluetooth-control', '--features', 'native',
                      '--bin', 'bluetooth-control-check'], extra={'RUSTFLAGS': FLAGS})
        run(common + ['--target-dir', actors, '-p', 'apple-bluetoothd'], extra={'RUSTFLAGS': FLAGS})
        for name in ('bluetooth-control-check', 'apple-bluetoothd'):
            (modules / name).write_bytes(compact((actors / 'aarch64-unknown-none/release' / name).read_bytes()))
    lines = [owner if line.startswith('native apple-pcie-link ') else line for line in base.splitlines()]
    if lines.count(owner) != 1:
        raise SystemExit('recipe has no apple-pcie-link line')
    if a.credentials:
        lines = ['channel wifiethernet', 'channel wifinetservice', 'channel wifinetready', 'channel wifinetadmin',
                 'channel wifiview', 'channel wifiresolver', *lines, ]
        lines.insert(next(i for i, l in enumerate(lines) if l.startswith('broker ')) + 1, WIFI_BROKER)
        at = lines.index(owner)
        lines[at + 1:at + 1] = [WIFI_NET, CHECKS[a.check]]
    if a.bluetooth:
        # The Bluetooth control service through its own broker, and one read of it: describe, status, a
        # discovery (device list in the log) and the paired devices. Nothing is paired or connected.
        lines = ['channel btowner', 'channel btadmin', 'channel btview', *lines]
        lines.insert(next(i for i, l in enumerate(lines) if l.startswith('broker ')) + 1, BLUETOOTH_BROKER)
        # Bluetooth's own process, started first so its DMA region is waiting when the owner starts.
        lines.insert(lines.index(owner), BLUETOOTH_SERVICE + (' %diag-msi=1' if a.bluetooth_msi else '')
                     + (' %diag-no-flr=1' if a.bluetooth_no_flr else ''))
        lines.insert(lines.index(owner) + 1, 'native bluetooth-control-check @btview=view %mode=read')
    # A fed watchdog lets the run outlast the loader's 60 s timer (wifi-capture.py --runtime). When the session
    # ends, init restarts through powerd and the SMC: back at m1n1 in about 27 s instead of a watchdog reset.
    lines = [l.replace('%seconds=0', '%seconds=$apple-watchdog-seconds') if l.startswith('native apple-watchdog ') else l
             for l in lines]
    lines = [l + ' @smcpower=power @smcsystem=restart' if l.startswith('native apple-smc ') else l for l in lines]
    lines = ['channel smcpower', 'channel smcsystem', 'channel powersystem', 'channel powerready', *lines]
    if lines[-1] != 'sleep 604800000':
        raise SystemExit('recipe no longer ends with the retained park')
    lines[-1:] = ['native powerd @smcpower=smc @powerready=ready @smcsystem=smc-system @powersystem=system',
                  'require powerready 5000 7265616479', 'require sessiondone 90000000 646f6e65', 'reboot powersystem']
    conf = '\n'.join(lines) + '\n'
    (out / 'init.conf').write_text(conf)
    selected = {name: modules / name for name in names}
    selected.update({name: cache / name for name in recipe.BASE_DATA})
    selected['wifi-4387.bin'] = modules / 'wifi-4387.bin'
    if tls:
        selected['tls-roots.pem'] = TLS_ROOTS
    if a.bluetooth:
        selected['bluetooth-4387.bin'] = modules / 'bluetooth-4387.bin'
        selected['bluetooth-control-check'] = modules / 'bluetooth-control-check'
        selected['apple-bluetoothd'] = modules / 'apple-bluetoothd'
    selected['init.conf'] = out / 'init.conf'
    packer = load('wifi_pack', ROOT / 'dross/rv64/pack.py')
    packer.pack(out / 'desktop.bundle', sorted(selected.items()), include_entropy=False)
    head = subprocess.check_output(['git', '-C', str(ROOT), 'rev-parse', 'HEAD'], text=True).strip()
    dirty = bool(subprocess.check_output(['git', '-C', str(ROOT), 'status', '--porcelain'], text=True).strip())
    manifest = {'source': head, 'dirty': dirty, 'firmware_source': str(a.firmware), 'firmware': firmware, 'bluetooth_firmware': bluetooth,
                'Image': {'sha256': sha(out / 'kernel.Image')}, 'bundle': {'sha256': sha(out / 'desktop.bundle')},
                'init.conf': conf}
    (out / 'manifest.json').write_text(json.dumps(manifest, indent=2) + '\n')
    print(json.dumps({k: manifest[k] for k in ('source', 'dirty', 'Image', 'bundle')}, indent=2))


if __name__ == '__main__':
    main()
