#!/usr/bin/env python3
"""Build a OnePlus 6 or 6T image that boots into Oscar's touch shell; no phone commands.

The CPU window server draws on the firmware framebuffer at a scale of 3, with the status bar clear of the
notch. qcom-touchd reads the touchscreen and phone-buttonsd the volume and power keys for as long as the
phone is up, and oscar-touch-seat passes their contacts and keys to the window server's seat.
oscar-phone-status reads the battery from the PMIC for the status bar.

The phone runs until it is reset: no cable, no session and no end. The hardware watchdog is not armed and
guarded operations keep only their deadlines (build_enchilada.py --normal-use, phone/WATCHDOG.md). dwc3d offers the USB console (the kernel log, 1209:0002) whenever a host is
plugged in. To reset the phone, hold power for about 12 s.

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
# As user/dwc3d/tools/capture-console-image.py gives them to the console, without the UFS grants: those belong
# to the modem owner, which installs the Apps/UFS domain when it starts (the USB bank goes beside it).
USB = ['@resource/qcom-usb-power=resource/qcom-usb-power',
       '@resource/qcom-usb-dma=resource/qcom-usb-dma', '%qcom-usb-dma-group=$qcom-usb-dma-group',
       '@resource/qcom-usb-core=resource/qcom-usb-core', '@resource/qcom-usb-qscratch=resource/qcom-usb-qscratch',
       '@resource/qcom-usb-phy=resource/qcom-usb-phy', '%qcom-usb-phy-seq=$qcom-usb-phy-seq',
       '@resource/system=resource/system']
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


def configuration(board, probe_ms):
    """init.conf for normal use, or with `probe_ms` for a test session that long under the probe watchdog."""
    width, height = PANEL[board]['size']
    cutout = PANEL[board]['cutout']
    if probe_ms is None:
        # 0 is no end, to both workers. init has nothing more to do: it sleeps (ten years) rather than exit.
        usb, session_ms = '%usb-stay=1', 0
        end = ['sleep 315360000000', 'reboot', '']
    else:
        until = probe_ms + TAIL_MS
        usb, session_ms = f'%usb-until-ms={until} %usb-session-ms={probe_ms}', probe_ms
        end = [f'wait usbdone {until + 1000}', 'sleep 300', 'reboot', '']
    fonts = ' '.join(f'@module/{name}=file/{name}' for name in FONTS)
    apps = ' '.join([*[f'@module/{name}=module/{name}' for name in APPS],
                     *[f'@module/{name}={handle}' for name, (_, handle) in GRANTS.items()]])
    return '\n'.join([
        'channel usbdone', 'channel frames', 'channel keys', 'channel status', 'channel seat', 'channel launch',
        'channel keyboard', 'channel locadmin', 'channel services',
        # The service broker. Programs reach what a machine has through it: GPS finds location/control, which
        # phone-modemd registers and serves; the modem starts the first time GPS asks for it.
        'broker @locadmin=admin/location @services=view/desktop %rules/desktop=location/control:location',
        # Before the console, so the Apps/UFS domain is installed before the USB bank, as on every earlier boot.
        'native phone-modemd @locadmin=services ' + ' '.join(MODEM),
        'native dwc3d @usbdone=done ' + ' '.join(USB) + ' ' + usb,
        'native oscar-session @module/oscar-windowd=module/oscar-windowd @display=display @seat=input '
        '@launch=launcher @keyboard=client/keyboard @status=status %app=none %mobile=1 '
        f'%cutout={cutout[0]}x{cutout[1]} %width=$display-width %height=$display-height %stride=$display-stride '
        f'%offset=$display-offset %format=$display-format %scale={SCALE}',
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
        *end])


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument('--stock', type=Path, required=True, help='stock appended DTB')
    p.add_argument('--mainline', type=Path, required=True, help='mainline enchilada or fajita DTB; it names the board')
    p.add_argument('--out', type=Path, required=True, help='a new directory under target/')
    p.add_argument('--record', type=Path, required=True, help='a new JSON file, kept in results/')
    p.add_argument('--board-dir', type=Path, required=True,
                   help="the phone's bdwlan.* files (driver/wcn3990/BOARD-DATA.json), packed for phone-modemd")
    p.add_argument('--probe', type=int, metavar='SESSION_MS',
                   help='a test image: the probe watchdog, a USB session this long (10000..600000), then a reboot')
    a = p.parse_args()
    if a.probe is not None and not 10_000 <= a.probe <= 600_000:
        p.error('--probe must be 10000..600000: the kernel refuses a longer USB session')
    out, record = a.out.resolve(), a.record.resolve()
    if out.exists() or record.exists():
        p.error('fresh --out and --record required; never replace an artifact that was booted')
    inputs = {'stock': a.stock.resolve(), 'mainline': a.mainline.resolve()}
    # The board data files phone-modemd gets, one record each, as driver/wcn3990/BOARD-DATA.json names them.
    for row in json.loads((REPO / 'driver/wcn3990/BOARD-DATA.json').read_text())['files']:
        inputs['board/' + row['file']] = (a.board_dir / row['file']).resolve()
    board = enchilada_dtb.board(fdt.parse(inputs['mainline'].read_bytes()))
    if board not in PANEL:
        p.error(f"no touch shell for {board}: the kernel's touch session knows the 6's and 6T's sensors only")
    git = lambda *c: subprocess.check_output(['git', *c], cwd=REPO, text=True).strip()
    head, clean = git('rev-parse', 'HEAD'), git('status', '--porcelain') == ''
    out.mkdir(parents=True)
    (out / 'input.conf').write_text(configuration(board, a.probe))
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
        modules = [module(user / 'aarch64-unknown-none/release/dwc3d', 'dwc3d'),
                   module(out / 'cargo-buttonsd/aarch64-unknown-none/release/phone-buttonsd', 'phone-buttonsd'),
                   module(user / 'aarch64-unknown-none/release/qcom-touchd', 'qcom-touchd'),
                   module(user / 'aarch64-unknown-none/release/serviced', 'serviced'),
                   module(user / 'aarch64-unknown-none/release/phone-modemd', 'phone-modemd'),
                   f'bdwlan={out / "bdwlan.bundle"}',
                   *[module(desktop / 'aarch64-unknown-none/release' / name, name) for name in DESKTOP],
                   *[f'{name}={ROOT / "desktop/fonts" / name}' for name in FONTS],
                   *[f'{name}={path}' for name, (path, _) in GRANTS.items()]]
        run([sys.executable, 'phone/build_enchilada.py', '--stock-dtb', str(inputs['stock']),
             '--mainline-dtb', str(inputs['mainline']), '--out', str(out), '--config', str(out / 'input.conf'),
             *[x for m in modules for x in ('--module', m)], '--probe-watchdog',
             *(['--normal-use'] if a.probe is None else ['--usb-session-ms', str(a.probe)])],
            CARGO_TARGET_DIR=str(out / 'cargo'))
    image = out / f'dross-{board}.img'
    names = [f'dross-{board}.img', f'dross-{board}.dtb', 'dross.Image', 'init.elf', 'init.conf', 'native.bundle',
             'dwc3d.elf', 'qcom-touchd.elf', 'serviced.elf', 'phone-modemd.elf', 'bdwlan.bundle', 'phone-buttonsd.elf', *[f'{name}.elf' for name in DESKTOP]]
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
        'scope': 'CPU oscar-windowd on the firmware framebuffer, %mobile=1 at scale 3 with the notch as %cutout; '
                 'qcom-touchd with the Cold5 touch authority and phone-buttonsd with the PMIC and slider pin read grants '
                 ', through oscar-touch-seat to the seat; oscar-phone-status with the three '
                 'read-only PMIC battery grants; '
                 'dwc3d as the USB console with USB power profile 7; phone-modemd with the UFS, RMTFS, MSS and WLFW '
                 'grants and the board data, serving location/control, which reads the modem firmware from the active '
                 "slot's modem partition and starts the modem the first time a client starts GPS. "
                 + ('The hardware watchdog is not armed; guarded operations keep their deadlines against a counter the '
                    'kernel renews. Nothing ends the boot but a reset (hold power about 12 s). ' if a.probe is None else
                    'A USB session feeds the probe watchdog while a host drives the bus; reboot at the end. ')
                 + 'No GPU, no Wi-Fi association; storage is the read-only modem partition and the NV snapshot.',
        'unverified': ['the cutout estimate']
        + (['the deadline guard on the phone: touch, keys and battery reads for minutes with the cable out',
            'the power-key reset as the way out (the PON registers say 10.3 s then 2 s; not tried under Dross)',
            'dwc3d across an unplug and a replug',
            'phone-modemd and GPS in the normal-use shell'] if a.probe is None else []),
    }
    record.parent.mkdir(parents=True, exist_ok=True)
    record.write_text(json.dumps(result, indent=1) + '\n')
    print(json.dumps({'image': str(image), 'bytes': image.stat().st_size, 'sha256': sha(image),
                      'record': str(record), 'clean': result['worktree_clean']}, indent=1))
    print('no phone commands were run')


if __name__ == '__main__':
    main()
