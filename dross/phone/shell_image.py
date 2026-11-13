#!/usr/bin/env python3
"""Build a OnePlus 6 or 6T image that boots into Oscar's touch shell; no phone commands.

The CPU window server draws on the firmware framebuffer at a scale of 3, with the status bar clear of the
notch. qcom-touchd reads the touchscreen and phone-buttonsd the volume and power keys for as long as the
phone is up, and oscar-touch-seat passes their contacts and keys to the window server's seat.
oscar-phone-status reads the battery from the PMIC for the status bar.

The phone runs until it is restarted: no cable, no session and no end. The hardware watchdog is not armed and
guarded operations keep only their deadlines (build_enchilada.py --normal-use, phone/WATCHDOG.md). Whenever a
host is plugged in, dwc3d offers it the USB console (the kernel log) and a network (1209:0003), with Dropbear
behind it on the phone's link-local address: the Unix side of unix/build.py --arch aarch64, which must have been
run in this checkout. The image's own key for root is --out/phone-client:

    python3 dross/phone/usb_host.py --key OUT/phone-client --out NEW.json --shell
    python3 dross/desktop/tools/ship.py --host 'fe80::64:72ff:fe6f:7373%enN' --key OUT/phone-client PROGRAM

To restart it into Android from the Mac: python3 dross/phone/usb_console.py --restart, or `reboot` over SSH.
Holding power for about 12 s resets it when it answers neither.

Normal-use images of a board with pinned GPU firmware take the GPU route (--cpu leaves it out).
--gpu FIRMWARE_DIR --gpu-windowd ELF adds the GPU route: the session starts the native Turnip window server
(oscar-windowd-gpu, built for aarch64-unknown-dross against a Turnip SDK from driver/adreno630/tools/build-turnip.py)
with the GPU owner grants and the board's firmware from gpu-firmware.json: the GMU and SQE images both phones share
and the phone's own signed ZAP, each checked against its pin. If the GPU does not start, the GPU window server hands
the session back its handles and the session starts the CPU window server, which the image always carries.

--probe SESSION_MS builds the test image instead: the strict probe watchdog, fed only while a host drives the
bus, and a reboot at the end of the session.

Home lists the native programs of the one program table (desktop/tools/ship.py), the same as any other
machine's: until the phone has a root to ship programs to, the image carries them. Those that want a disk or a
network start without one. The clock
is the image's build time plus the time since boot, in UTC. Wi-Fi is left out of the status bar: nothing
reads it yet. The battery is left out too whenever a sample fails a read or a check.
"""
import argparse
import hashlib
import json
import os
import subprocess
import sys
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
REPO = ROOT.parent
sys.path.insert(0, str(ROOT / 'phone'))
import enchilada_dtb  # noqa: E402
import fdt  # noqa: E402

# Panel pixels, as aarch64/phone.py has them for the same phones (the 6's notch, the 6T's teardrop); the
# cutouts are estimates until they are measured. The board comes from the mainline tree's compatible.
PANEL = {'enchilada': {'size': (1080, 2280), 'cutout': (330, 126)},
         'fajita': {'size': (1080, 2340), 'cutout': (150, 96)}}
SCALE = 3
sys.path.insert(0, str(ROOT / 'desktop/tools'))
import ship  # noqa: E402
APPS, RECIPES, GRANTS, BUILD_ENV = ship.image_apps('aarch64')
FONTS = ['NotoSans-Regular.ttf', 'NotoSansMono-Regular.ttf']
CORE = ['oscar-session', 'oscar-windowd', 'oscar-touch-seat', 'oscar-phone-status', 'oscar-keyboard',
        'oscar-launcher']
DESKTOP = [*CORE, *APPS]
# As phone/buttonscheck/grants.json gives them to buttonsd's self test.
KEYS = ['resource/qcom-pmic-pon-read', 'resource/qcom-pmic-keys-read', 'hardware/qcom-tlmm-gpio24',
        'hardware/qcom-tlmm-gpio52', 'hardware/qcom-tlmm-gpio124', 'hardware/qcom-tlmm-gpio126',
        'resource/qcom-keys-irq-control', 'resource/qcom-tlmm-irq']
# driver/pmi8998-battery GRANTS: read-only.
BATTERY = ['resource/qcom-pmic-revid-read', 'resource/qcom-pmic-charger-read', 'resource/qcom-pmic-fg-read']
# As user/dwc3d/tools/capture-console-image.py gives them to the console. The modem owner installs the Apps/UFS
# domain when it starts (the USB bank goes beside it); dwc3d waits up to 5 s for it, then installs it with its own
# copy of the UFS grants, so the console comes up without the modem owner.
USB = ['%ufs-domain=phone-modemd', '@resource/qcom-ufs-power=resource/qcom-ufs-power',
       '@resource/qcom-ufs-dma=resource/qcom-ufs-dma', '%qcom-ufs-dma-group=$qcom-ufs-dma-group',
       '@resource/qcom-usb-power=resource/qcom-usb-power',
       '@resource/qcom-usb-dma=resource/qcom-usb-dma', '%qcom-usb-dma-group=$qcom-usb-dma-group',
       '@resource/qcom-usb-core=resource/qcom-usb-core', '@resource/qcom-usb-qscratch=resource/qcom-usb-qscratch',
       '@resource/qcom-usb-phy=resource/qcom-usb-phy', '%qcom-usb-phy-seq=$qcom-usb-phy-seq',
       '@resource/system=resource/system',
       # The phone's own serial number as the USB serial string, so a host with two phones can name one.
       '%usb-serial=$qcom-serial']
# The Bluetooth controller's patch and configuration, as phone/plans/bluetooth.md pins them: the files of the OTA's
# bluetooth partition image, the same on both phones' images.
BT_FIRMWARE = {'crbtfw21': ('image/crbtfw21.tlv', 217676, 'd2d072cfe6f5f7e0f767d4b16125636384362584d99df1f8b0d88c6ad7f54862'),
               'crnv21': ('image/crnv21.bin', 4619, '12b6244bc3819272c94db4d14beb39edd00b4221638389b9f7da5d902dcb0d1b')}
# phone-modemd, the modem owner: the UFS lease and domain, the RMTFS, MSS and WLFW grants and the board data, as
# dwc3d's modem-partition check takes them. The MBA, modem and wlanmdsp come from the phone's own modem partition.
MODEM = ['@resource/qcom-ufs-power=resource/qcom-ufs-power', '@resource/qcom-ufs-regs=resource/qcom-ufs-regs',
         '@resource/qcom-ufs-dma=resource/qcom-ufs-dma', '%qcom-ufs-dma-group=$qcom-ufs-dma-group',
         '%qcom-ufs-dma-granule=$qcom-ufs-dma-granule',
         '@resource/qcom-rmtfs-publisher=resource/qcom-rmtfs-publisher',
         '%qcom-rmtfs-publisher-schema=$qcom-rmtfs-publisher-schema',
         '%qcom-rmtfs-snapshot-bytes=$qcom-rmtfs-snapshot-bytes', '@resource/qcom-mss-power=resource/qcom-mss-power',
         '@resource/qcom-mss-start=resource/qcom-mss-start',
         '@resource/qcom-wlfw-discovery=resource/qcom-wlfw-discovery', '@module/bdwlan=firmware/bdwlan']
# dwc3d's SESSION_TAIL_MS: the console stops this long after the session's span.
TAIL_MS = 11_000
GPU_FIRMWARE = json.loads((ROOT / 'phone/gpu-firmware.json').read_text())
# The GPU owner grants, as the 6's gpu-compositor-1 gave them to its window server
# (results/oneplus-6/port-20261111/graphics/compositor1-native-acceptance.json); oscar-session passes them on.
GPU = ['@resource/qcom-gpu-power=resource/qcom-gpu-power', '@resource/qcom-adreno-gmu-dma=resource/qcom-adreno-gmu-dma',
       '@resource/qcom-adreno-gmu-regs=resource/qcom-adreno-gmu-regs',
       '@resource/qcom-adreno-gpu-regs=resource/qcom-adreno-gpu-regs', '@resource/qcom-adreno-pdc=resource/qcom-adreno-pdc',
       '@resource/qcom-adreno-pdc-seq=resource/qcom-adreno-pdc-seq', '@hardware/qcom-cmd-db=hardware/qcom-cmd-db',
       '%qcom-adreno-gmu-dma-group=$qcom-adreno-gmu-dma-group',
       '%qcom-adreno-gmu-dma-granule=$qcom-adreno-gmu-dma-granule', '%qcom-adreno-chip-id=$qcom-adreno-chip-id',
       '%qcom-cmd-db-bytes=$qcom-cmd-db-bytes', '@resource/qcom-adreno-gpu-dma=resource/qcom-adreno-gpu-dma',
       '%qcom-adreno-gpu-dma-group=$qcom-adreno-gpu-dma-group',
       '%qcom-adreno-gpu-dma-granule=$qcom-adreno-gpu-dma-granule',
       '@resource/qcom-adreno-zap-auth=resource/qcom-adreno-zap-auth',
       '@module/gmu=gmu', '@module/sqe=sqe', '@module/zap=zap', '@module/oscar-windowd-gpu=module/oscar-windowd-gpu']


def gpu_firmware(board, directory):
    """The board's GPU firmware in `directory`, each file checked against its pin: (module name, path) pairs."""
    pins = {**GPU_FIRMWARE['shared'], 'a630_zap.elf': {'module': 'zap', **GPU_FIRMWARE['zap'][board]}}
    found = []
    for name, pin in pins.items():
        path = (directory / name).resolve()
        if path.stat().st_size != pin['bytes'] or sha(path) != pin['sha256']:
            raise SystemExit(f'{path}: not the {board} {name} gpu-firmware.json pins')
        found.append((pin['module'], path))
    return found


def configuration(board, probe_ms, bluetooth=False, gpu=False):
    """init.conf for normal use, or with `probe_ms` for a test session that long under the probe watchdog; with `gpu`
    the session gets the GPU route as well as the CPU window server."""
    gmu, sqe = (GPU_FIRMWARE['shared'][n]['bytes'] for n in ['a630_gmu.bin', 'a630_sqe.fw'])
    gpu_grants = ' ' + ' '.join([*GPU, f'%gmu-bytes={gmu}', f'%sqe-bytes={sqe}']) if gpu else ''
    width, height = PANEL[board]['size']
    cutout = PANEL[board]['cutout']
    if probe_ms is None:
        # 0 is no end, to both workers. init has nothing more to do but wait (ten years) for the console to say
        # the host asked for a restart, which is the only thing dwc3d says in normal use.
        usb, session_ms = '%usb-stay=1', 0
        end = ['wait usbdone 315360000000', 'sleep 300', 'reboot', '']
    else:
        until = probe_ms + TAIL_MS
        usb, session_ms = f'%usb-until-ms={until} %usb-session-ms={probe_ms}', probe_ms
        end = [*(['wait btdone 5000'] if bluetooth else []), f'wait usbdone {until + 1000}', 'sleep 300', 'reboot', '']
    fonts = ' '.join(f'@module/{name}=file/{name}' for name in FONTS)
    apps = ' '.join([*[f'@module/{name}=module/{name}' for name in APPS],
                     *[f'@module/{name}={handle}' for name, (_, handle) in GRANTS.items()]])
    return '\n'.join([
        'channel usbdone', 'channel frames', 'channel keys', 'channel status', 'channel seat', 'channel launch',
        'channel keyboard', 'channel locadmin', 'channel services', 'channel ethernet', 'channel netready',
        'channel tcp6', 'netservice netservice', *(['channel btadmin', 'channel btdone'] if bluetooth else []),
        *(['channel usbup'] if gpu else []),
        # The service broker. Programs reach what a machine has through it: GPS finds location/control, which
        # phone-modemd registers and serves; the modem starts the first time GPS asks for it. Bluetooth's owner
        # registers on its own admin end.
        'broker @locadmin=admin/location @services=view/desktop '
        + ('@btadmin=admin/bluetooth %rules/desktop=location/control:location,bluetooth/control:bluetooth'
           if bluetooth else '%rules/desktop=location/control:location'),
        # Before the console, so the Apps/UFS domain is installed before the USB bank, as on every earlier boot.
        'native phone-modemd @locadmin=services ' + ' '.join(MODEM),
        'native dwc3d @usbdone=done @ethernet=ethernet ' + ('@usbup=up ' if gpu else '') + ' '.join(USB) + ' ' + usb,
        # The GPU's start takes the power coordinator and the boot guard for seconds: the console holds its power and
        # runs first, so whatever the GPU route does is seen over USB.
        *(['wait usbup 10000'] if gpu else []),
        # Bluetooth's owner, as phone/btcheck/src/btd.rs gives the line: it starts with Bluetooth off and touches
        # nothing until something asks for power.
        *(['native btd @btadmin=services @btdone=done @resource/qcom-bt-power=resource/qcom-bt-power '
           '@module/crbtfw21=firmware/crbtfw21 @module/crnv21=firmware/crnv21 '
           f'%bt-patch-bytes={BT_FIRMWARE["crbtfw21"][1]} %bt-nvm-bytes={BT_FIRMWARE["crnv21"][1]} '
           f'%session-ms={session_ms}'] if bluetooth else []),
        # The phone's fixed link-local address on the cable; nothing is routed beyond it.
        'native unix-netd @ethernet=ethernet %ip=169.254.64.2 %prefix=16 @netservice=service @netready=ready '
        '@tcp6=native/network',
        'native oscar-session @module/oscar-windowd=module/oscar-windowd @display=display @seat=input '
        '@launch=launcher @keyboard=client/keyboard @status=status %app=none %mobile=1 '
        f'%cutout={cutout[0]}x{cutout[1]} %width=$display-width %height=$display-height %stride=$display-stride '
        f'%offset=$display-offset %format=$display-format %scale={SCALE}' + gpu_grants,
        f'native oscar-keyboard @keyboard=window %width={width // SCALE} %screen-height={height // SCALE}',
        f'native oscar-launcher @launch=windowd @services=services {apps} {fonts} %max-width={width // SCALE - 12} '
        f'%max-height={height // SCALE - 28} %touch=1',
        # The sensor after the screen is up, as the window check ordered them.
        'native qcom-touchd @frames=frames @resource/qcom-touch-cold-power=resource/qcom-touch-cold-power '
        f'%session-ms={session_ms}',
        # The kernel, or a probe's USB session, keeps the boot alive: the key worker takes no watchdog steps.
        'native phone-buttonsd @keys=keys ' + ' '.join(f'@{name}={name}' for name in KEYS)
        + f' %session-ms={session_ms} %guard-steps=0',
        'native oscar-touch-seat @frames=frames @keys=keys @seat=seat',
        'native oscar-phone-status @status=status ' + ' '.join(f'@{name}={name}' for name in BATTERY),
        # The shell is up by here whatever the network does. Then SSH, for a host on the cable.
        'wait netready 5000',
        'native tcp6-relay @tcp6=network %port=22',
        'start /bin/busybox sh /etc/phone-sshd.sh',
        *end])


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument('--stock', type=Path, required=True, help='stock appended DTB')
    p.add_argument('--mainline', type=Path, required=True, help='mainline enchilada or fajita DTB; it names the board')
    p.add_argument('--out', type=Path, required=True, help='a new directory under target/')
    p.add_argument('--record', type=Path, required=True, help='a new JSON file, kept in results/')
    p.add_argument('--bluetooth', type=Path, metavar='IMAGE',
                   help="the OTA's bluetooth partition image (FAT), or a directory with its two files: adds Bluetooth's owner, btd, with the controller's "
                        'patch and configuration from it, checked against their pinned hashes')
    p.add_argument('--board-dir', type=Path, required=True,
                   help="the phone's bdwlan.* files (driver/wcn3990/BOARD-DATA.json), packed for phone-modemd")
    p.add_argument('--gpu', type=Path, metavar='FIRMWARE_DIR',
                   help="the GPU route: a directory with this phone's a630_gmu.bin, a630_sqe.fw and a630_zap.elf")
    p.add_argument('--cpu', action='store_true',
                   help='a normal-use image without the GPU route, for a board whose GPU firmware is pinned')
    p.add_argument('--gpu-windowd', type=Path, metavar='ELF',
                   help='with --gpu: oscar-windowd-gpu built with the Turnip SDK (feature turnip), compacted by '
                        'rv64/module.py')
    p.add_argument('--without', action='append', default=[], metavar='PROGRAM',
                   help="leave a program of the table out of the image, with the files the launcher grants it: ABL takes "
                        "at most 83.49 MiB of kernel and ramdisk (phone/mkboot.py), and the GPU route's window server "
                        "is 13.5 MB")
    p.add_argument('--probe', type=int, metavar='SESSION_MS',
                   help='a test image: the probe watchdog, a USB session this long (10000..600000), then a reboot')
    a = p.parse_args()
    global APPS, DESKTOP, GRANTS
    if unknown := set(a.without) - set(APPS):
        p.error(f'--without: not in the image: {sorted(unknown)}')
    APPS = [name for name in APPS if name not in a.without]
    DESKTOP = [*CORE, *APPS]
    GRANTS = {name: grant for name, grant in GRANTS.items()
              if not any(grant[1].startswith(f'grant/{left}/') for left in a.without)}
    if (a.gpu is None) != (a.gpu_windowd is None):
        p.error('--gpu and --gpu-windowd go together')
    if a.cpu and a.gpu:
        p.error('--cpu is the image without --gpu')
    if a.probe is not None and not 10_000 <= a.probe <= 600_000:
        p.error('--probe must be 10000..600000: the kernel refuses a longer USB session')
    out, record = a.out.resolve(), a.record.resolve()
    if out.exists() or record.exists():
        p.error('fresh --out and --record required; never replace an artifact that was booted')
    inputs = {'stock': a.stock.resolve(), 'mainline': a.mainline.resolve()}
    unix = ROOT / 'unix/target/aarch64'
    built = {'unixd': unix / 'kernel/aarch64-unknown-none/release/unixd',
             'unix-netd': unix / 'native/aarch64-unknown-none/release/unix-netd',
             'unix-build-manifest': unix / 'build-manifest.json'}
    if not all(path.is_file() for path in built.values()):
        p.error('the Unix side is not built in this checkout: run python3 dross/unix/build.py --arch aarch64')
    inputs.update(built)
    # The board data files phone-modemd gets, one record each, as driver/wcn3990/BOARD-DATA.json names them.
    for row in json.loads((REPO / 'driver/wcn3990/BOARD-DATA.json').read_text())['files']:
        inputs['board/' + row['file']] = (a.board_dir / row['file']).resolve()
    board = enchilada_dtb.board(fdt.parse(inputs['mainline'].read_bytes()))
    if board not in PANEL:
        p.error(f"no touch shell for {board}: the kernel's touch session knows the 6's and 6T's sensors only")
    # Normal use takes the GPU route on a board with pinned GPU firmware; the session falls back to the CPU window
    # server by itself if the GPU does not start. A probe image takes it only when asked.
    if a.probe is None and board in GPU_FIRMWARE['zap'] and not (a.gpu or a.cpu):
        p.error(f'{board} has pinned GPU firmware (gpu-firmware.json): normal use takes the GPU route; give --gpu and '
                '--gpu-windowd, or --cpu for an image without it')
    firmware = gpu_firmware(board, a.gpu) if a.gpu else []
    if a.gpu:
        inputs['oscar-windowd-gpu'] = a.gpu_windowd.resolve()
        inputs.update({module: path for module, path in firmware})
    git = lambda *c: subprocess.check_output(['git', *c], cwd=REPO, text=True).strip()
    head, clean = git('rev-parse', 'HEAD'), git('status', '--porcelain') == ''
    out.mkdir(parents=True)
    if a.bluetooth:
        source = a.bluetooth.resolve()
        if not source.is_dir():
            inputs['bluetooth'] = source
        for name, (path, length, digest) in BT_FIRMWARE.items():
            if source.is_dir():
                # The two files already copied out of the image, for a build host without mtools.
                inputs['bluetooth/' + name] = source / Path(path).name
                (out / name).write_bytes(inputs['bluetooth/' + name].read_bytes())
            else:
                subprocess.run(['mcopy', '-i', str(source), '::' + path, str(out / name)], check=True)
            if (out / name).stat().st_size != length or sha(out / name) != digest:
                p.error(f'{path} in {a.bluetooth} is not the pinned file')
    (out / 'input.conf').write_text(configuration(board, a.probe, bool(a.bluetooth), gpu=bool(a.gpu)))
    commands = []
    env = dict(os.environ, CARGO_NET_OFFLINE='true')
    began = time.time_ns()
    with (out / 'build.log').open('w') as log:
        def run(command, **extra):
            commands.append(command)
            subprocess.run(command, cwd=ROOT, env=dict(env, **extra), stdout=log, stderr=subprocess.STDOUT, check=True)

        def module(binary, name):
            run([sys.executable, 'rv64/module.py', str(binary), str(out / f'{name}.elf')])
            return f'{name}={out / f"{name}.elf"}'
        user = out / 'cargo-user'
        cargo = ['cargo', 'build', '--offline', '--locked', '--release', '--target', 'aarch64-unknown-none']
        run([*cargo, '-p', 'dwc3d', '--features', 'native', '--bin', 'dwc3d', '--target-dir', str(user)])
        run([*cargo, '-p', 'qcom-platform', '--features', 'native', '--bin', 'qcom-touchd', '--target-dir', str(user)])
        run([*cargo, '-p', 'dross-serviced', '--target-dir', str(user)])
        run([*cargo, '-p', 'tcp6-relay', '--bin', 'tcp6-relay', '--target-dir', str(user)])
        # BusyBox, Dropbear and this image's own host and client keys.
        import stage_unix
        stage_unix.stage(unix, out)
        run([*cargo, '-p', 'phone-modemd', '--features', 'native', '--bin', 'phone-modemd', '--target-dir', str(user)])
        run([sys.executable, str(REPO / 'driver/wcn3990/tools/pack-board-data.py'), '--source', str(a.board_dir.resolve()),
             '--out', str(out / 'bdwlan.bundle')])
        desktop = out / 'cargo-desktop'
        run([*cargo, '--manifest-path', 'desktop/Cargo.toml', '--target-dir', str(desktop),
             '-p', 'oscar-desktop-native', '-p', 'oscar-touch-seat', '-p', 'oscar-launcher', '-p', 'oscar-keyboard',
             '--features', 'oscar-desktop-native/native,oscar-launcher/native,oscar-keyboard/native',
             *[x for name in CORE for x in ('--bin', name)]])
        # Each program as the table builds it for any machine.
        for name in APPS:
            run(['cargo', 'build', '--offline', '--locked', '--release', '--manifest-path', 'desktop/Cargo.toml',
                 '--target-dir', str(desktop), *RECIPES[name][0]], **BUILD_ENV)
        run([*cargo, '--manifest-path', 'phone/buttonsd/Cargo.toml', '--target-dir', str(out / 'cargo-buttonsd')])
        if a.bluetooth:
            run([*cargo, '--manifest-path', 'phone/btcheck/Cargo.toml', '--bin', 'phone-btd',
                 '--target-dir', str(out / 'cargo-btd')])
        modules = [module(user / 'aarch64-unknown-none/release/dwc3d', 'dwc3d'),
                   module(out / 'cargo-buttonsd/aarch64-unknown-none/release/phone-buttonsd', 'phone-buttonsd'),
                   module(user / 'aarch64-unknown-none/release/qcom-touchd', 'qcom-touchd'),
                   module(user / 'aarch64-unknown-none/release/serviced', 'serviced'),
                   module(user / 'aarch64-unknown-none/release/tcp6-relay', 'tcp6-relay'),
                   module(built['unixd'], 'unixd'), module(built['unix-netd'], 'unix-netd'),
                   f'rootfs.tar={out / "rootfs.tar"}',
                   *([module(out / 'cargo-btd/aarch64-unknown-none/release/phone-btd', 'btd'),
                      *[f'{name}={out / name}' for name in BT_FIRMWARE]] if a.bluetooth else []),
                   module(user / 'aarch64-unknown-none/release/phone-modemd', 'phone-modemd'),
                   f'bdwlan={out / "bdwlan.bundle"}',
                   *[module(desktop / 'aarch64-unknown-none/release' / name, name) for name in DESKTOP],
                   *[f'{name}={ROOT / "desktop/fonts" / name}' for name in FONTS],
                   *[f'{name}={path}' for name, (path, _) in GRANTS.items()],
                   *([f'oscar-windowd-gpu={inputs["oscar-windowd-gpu"]}'] if a.gpu else []),
                   *[f'{module}={path}' for module, path in firmware]]
        run([sys.executable, 'phone/build_enchilada.py', '--stock-dtb', str(inputs['stock']),
             '--mainline-dtb', str(inputs['mainline']), '--out', str(out), '--config', str(out / 'input.conf'),
             *[x for m in modules for x in ('--module', m)], '--probe-watchdog',
             *(['--normal-use'] if a.probe is None else ['--usb-session-ms', str(a.probe)])],
            CARGO_TARGET_DIR=str(out / 'cargo'))
    image = out / f'dross-{board}.img'
    names = [f'dross-{board}.img', f'dross-{board}.dtb', 'dross.Image', 'init.elf', 'init.conf', 'native.bundle',
             'dwc3d.elf', 'qcom-touchd.elf', 'serviced.elf', 'phone-modemd.elf', 'bdwlan.bundle', 'phone-buttonsd.elf',
             'tcp6-relay.elf', 'unixd.elf', 'unix-netd.elf', 'rootfs.tar', *[f'{name}.elf' for name in DESKTOP],
             *(['btd.elf', *BT_FIRMWARE] if a.bluetooth else [])]
    result = {
        'board': board, 'base_commit': head, 'worktree_clean': clean and git('rev-parse', 'HEAD') == head
        and git('status', '--porcelain') == '',
        'time_started_ns': began, 'time_finished_ns': time.time_ns(),
        'mode': 'normal use: no session and no end' if a.probe is None else f'probe: USB session of {a.probe} ms',
        'panel': PANEL[board], 'scale': SCALE, 'config': (out / 'input.conf').read_text(),
        'inputs': {k: {'path': str(f), 'bytes': f.stat().st_size, 'sha256': sha(f)} for k, f in inputs.items()},
        'fonts': {name: sha(ROOT / 'desktop/fonts' / name) for name in FONTS},
        'artifacts': {n: {'bytes': (out / n).stat().st_size, 'sha256': sha(out / n)} for n in names},
        'commands': commands, 'toolchain': subprocess.check_output(['rustc', '-vV'], text=True),
        'gpu': {'firmware': {module: sha(path) for module, path in firmware},
                'windowd': sha(inputs['oscar-windowd-gpu'])} if a.gpu else None,
        'scope': ('The Turnip oscar-windowd-gpu with the GPU owner grants and the board\'s pinned firmware, the CPU '
                  'oscar-windowd as its fallback; ' if a.gpu else 'CPU oscar-windowd; ')
                 + 'on the firmware framebuffer, %mobile=1 at scale 3 with the notch as %cutout; '
                 'qcom-touchd with the Cold5 touch authority and phone-buttonsd with the PMIC and slider pin read grants '
                 ', through oscar-touch-seat to the seat; oscar-phone-status with the three '
                 'read-only PMIC battery grants; '
                 'dwc3d as the USB console and network with USB power profile 7, installing the Apps/UFS domain itself '
                 'if phone-modemd has not within 5 s; unixd with BusyBox and Dropbear, '
                 'unix-netd at 169.254.64.2 and tcp6-relay to port 22; phone-modemd with the UFS, RMTFS, MSS and WLFW '
                 'grants and the board data, serving location/control, which reads the modem firmware from the active '
                 "slot's modem partition and starts the modem the first time a client starts GPS. "
                 + ('The hardware watchdog is not armed; guarded operations keep their deadlines against a counter the '
                    'kernel renews. Nothing ends the boot but a restart (usb_console.py --restart, or hold power about '
                    '12 s). ' if a.probe is None else
                    'A USB session feeds the probe watchdog while a host drives the bus; reboot at the end. ')
                 + ('btd with power profile 8, serving bluetooth/control with Bluetooth off until asked; nothing in '
                    'this image asks yet. ' if a.bluetooth else '')
                 + ('No Wi-Fi association' if a.gpu else 'No GPU, no Wi-Fi association') + '; storage is the read-only modem partition and the NV snapshot.',
        'without': a.without,
        'unverified': ['the cutout estimate']
        + (['the GPU route in the shell, and its fallback to the CPU window server'] if a.gpu else [])
        + (['the deadline guard on the phone: touch, keys and battery reads for minutes with the cable out',
            'the power-key reset as the way out (the PON registers say 10.3 s then 2 s; not tried under Dross)',
            'dwc3d across an unplug and a replug',
            'phone-modemd and GPS beside the Unix side and btd'] if a.probe is None else []),
    }
    record.parent.mkdir(parents=True, exist_ok=True)
    record.write_text(json.dumps(result, indent=1) + '\n')
    print(json.dumps({'image': str(image), 'bytes': image.stat().st_size, 'sha256': sha(image),
                      'record': str(record), 'clean': result['worktree_clean']}, indent=1))
    print('no phone commands were run')


if __name__ == '__main__':
    main()
