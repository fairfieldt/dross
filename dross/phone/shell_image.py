#!/usr/bin/env python3
"""Build a OnePlus 6 or 6T image that boots into Oscar's touch shell; no phone commands. Run it as
`cargo xtask image phone --out DIR -- --stock DTB --mainline DTB --board-dir DIR`, which builds the Unix side first and
checks the image against init's capacities and the app catalog, as for every other desktop.

The CPU window server draws on the firmware framebuffer at a scale of 3, with the status bar clear of the
notch. qcom-touchd drives the touchscreen and writes its contacts to the window server's seat, and phone-buttonsd
reads the volume and power keys, which oscar-touch-seat passes to the seat, for as long as the phone is up.
powerd reads the battery from the PMIC, and the status tray shows it in the status bar, as on every machine.

The phone runs until it is restarted: no cable, no session and no end. The hardware watchdog is not armed and
guarded operations keep only their deadlines (build_enchilada.py --normal-use, phone/WATCHDOG.md). Whenever a
host is plugged in, dwc3d offers it the USB console (the kernel log) and a network (1209:0003), with Dropbear
behind it on the phone's link-local address: the Unix side of unix/build.py --arch aarch64, which must have been
run in this checkout. Root logs in with the key the Mac keeps for that phone, the same for every image
(~/.config/dross/oneplus-6t/phone-client for the 6T, oneplus-6 for the 6; made the first time, --authorized-key
for another), and the phone makes its own host key on its first connection and keeps it on its disk:

    python3 dross/phone/usb_host.py --key ~/.config/dross/oneplus-6t/phone-client --out NEW.json --shell
    python3 dross/desktop/tools/ship.py --host 'fe80::64:72ff:fe6f:7373%enN' --key ~/.config/dross/oneplus-6t/phone-client PROGRAM

To restart it into Android from the Mac: python3 dross/phone/usb_console.py --restart, or `reboot` over SSH. To
restart it into its fastboot screen: usb_console.py --fastboot, or `reboot bootloader` over SSH. Holding power for
about 12 s resets it when it answers none of them.

Programs and files go on a disk mounted at /disk, with /oscar on it as on a desktop's root disk, so ship.py's
paths are the same everywhere and the launcher lists what is shipped. The disk is the phone's whole `userdata`
partition on UFS (LUN 0, Android's data partition as the GPT has it; Dross is the phone's OS), served by
ufsd, which owns UFS. Android's file system on it is cleared the first time, fsd formats it then, and what
is shipped or saved survives restarts.

--probe SESSION_MS builds the test image instead: the strict probe watchdog, fed only while a host drives the
bus, and a reboot at the end of the session.

Home lists the catalog's apps, the same as any other machine's. The image carries the native programs; those that want
a disk or a network start without one. What the catalog's `disk` names goes on the disk with ship.py --missing instead,
and Home lists it from then on: the browser and Python, too big for the boot partition with the rest, and the Linux
root (at /disk/linux, linked into the image's root at each boot) with the Linux programs, Terminal and Doom. The image
carries the browser's assets. The clock
is the image's build time plus the time since boot, in UTC. Wi-Fi (qcom-wland) joins networks saved in Settings or
with the `wifi` command; the status bar doesn't show it yet. The battery is left out whenever a sample fails a read
or a check.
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
import spmi  # noqa: E402

# Panel pixels, as aarch64/phone.py has them for the same phones (the 6's notch, the 6T's teardrop); the
# cutouts are estimates until they are measured. The board comes from the mainline tree's compatible.
PANEL = {'enchilada': {'size': (1080, 2280), 'cutout': (330, 126)},
         'fajita': {'size': (1080, 2340), 'cutout': (150, 96)}}
SCALE = 3
sys.path.insert(0, str(ROOT / 'desktop/tools'))
import ship  # noqa: E402
import browser_input  # noqa: E402
APPS, RECIPES, GRANTS, BUILD_ENV = ship.image_apps('phone')
# What cargo builds: the apps' programs and helpers the image carries. The browser and its supervisor are too big for
# the 64 MiB boot partition with the rest (the catalog's `disk`): the image lists the browser and carries its assets,
# and ship.py --missing, run by the install after the first boot from flash, puts the programs on the disk.
CARGO_APPS = list(RECIPES)
FONTS = ['NotoSans-Regular.ttf', 'NotoSansMono-Regular.ttf', 'NotoSans-Bold.ttf']  # Bold: the browser's chrome
# oscar-settingsd keeps the window server's settings (time zone, clock, layouts, key repeat, pointer), as on every desktop;
# oscar-resourced serves the apps' fonts, CA roots and word list.
CORE = ['oscar-session', 'oscar-windowd', 'oscar-touch-seat', 'oscar-keyboard',
        'oscar-launcher', 'oscar-settingsd', 'oscar-resourced']
# The resource service's pack (desktop_graph.resources_pack), a module: the phones have no root to keep it in.
RESOURCES = 'resources.pack'
DESKTOP = [*CORE, *[name for name in CARGO_APPS if name not in CORE]]
# How cargo builds those of CORE that aren't the catalog's (RECIPES has the rest): all of DESKTOP is built in one cargo
# invocation and linked against one shared toolkit (desktop/tools/toolkit.py), its module TOOLKIT_MODULE.
OWN = {'oscar-session': ['-p', 'oscar-desktop-native', '--features', 'native', '--bin', 'oscar-session'],
       'oscar-windowd': ['-p', 'oscar-desktop-native', '--features', 'native', '--bin', 'oscar-windowd'],
       'oscar-touch-seat': ['-p', 'oscar-touch-seat', '--bin', 'oscar-touch-seat'],
       'oscar-keyboard': ['-p', 'oscar-keyboard', '--features', 'native', '--bin', 'oscar-keyboard'],
       'oscar-launcher': ['-p', 'oscar-launcher', '--features', 'native', '--bin', 'oscar-launcher']}
TOOLKIT_MODULE = 'oscar-toolkit'
# The launcher's programs as one module (desktop_graph.launcher_packs), as on every other platform: the bundle holds 48
# modules (rv64/pack.py), and one each would leave no room for the toolkit.
PROGRAMS_PACK = 'launcher-programs.pack'
# As phone/buttonscheck/grants.json gives them to buttonsd's self test.
KEYS = ['hardware/qcom-tlmm-gpio24',
        'hardware/qcom-tlmm-gpio52', 'hardware/qcom-tlmm-gpio124', 'hardware/qcom-tlmm-gpio126', 'resource/qcom-tlmm-irq']
# The touchscreen's (kernel qcom_touch_power.rs): power profile 4, I2C12's registers and interrupt, and its five pins.
TOUCH = ['@resource/qcom-touch-power=resource/qcom-touch-power', '@resource/qcom-touch-se=resource/qcom-touch-se',
         '%se-base=$qcom-touch-se-base', '%se-size=$qcom-touch-se-size',
         '@resource/qcom-touch-irq=resource/qcom-touch-irq', '%irq=$qcom-touch-irq-source',
         *[f'@hardware/qcom-tlmm-gpio{pin}=hardware/qcom-tlmm-gpio{pin}' for pin in (49, 50, 88, 99, 125)]]
# The 6T's pack gauge (kernel qcom_gauge_power.rs): power profile 9, SE10's registers and its two bus pads.
GAUGE = ['@resource/qcom-gauge-power=resource/qcom-gauge-power', '@resource/qcom-gauge-se=resource/qcom-gauge-se',
         '%se-base=$qcom-gauge-se-base', '%se-size=$qcom-gauge-se-size',
         *[f'@hardware/qcom-tlmm-gpio{pin}=hardware/qcom-tlmm-gpio{pin}' for pin in (55, 56)]]
# dwc3d's grants (user/dwc3d/README.md). ufsd installs the Apps/UFS domain when it starts and the USB bank goes beside
# it: dwc3d asks for the bank until it is there. dwc3d has no UFS grant.
USB = ['%ufs-domain=ufsd', '@resource/qcom-usb-power=resource/qcom-usb-power',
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
# ufsd, the one owner of UFS (user/ufsd/src/phone.rs): the UFS lease, registers and domain.
UFS = ['@resource/qcom-ufs-power=resource/qcom-ufs-power', '@resource/qcom-ufs-regs=resource/qcom-ufs-regs',
       '@resource/qcom-ufs-dma=resource/qcom-ufs-dma', '%qcom-ufs-dma-group=$qcom-ufs-dma-group',
       '%qcom-ufs-dma-granule=$qcom-ufs-dma-granule']
# phone-modemd, the modem's files for modemd: the MBA, modem and wlanmdsp from the phone's own modem partition through
# ufsd's block/modem, sealed with the modem-start authority the kernel's seal takes, and the NV snapshot from ufsd.
MODEM_FILES = ['@resource/qcom-mss-start=resource/qcom-mss-start']
# modemd, the modem service: the MSS power, its SecureFirmware session and the IPC grant (doorbell, SMEM).
MODEM = ['@resource/qcom-mss-power=resource/qcom-mss-power', '@resource/qcom-mss-firmware=resource/qcom-mss-firmware',
         '@resource/qcom-ipc-modem=resource/qcom-ipc-modem']
# The disk's block device: ufsd serves the `userdata` partition as the broker service block/userdata, and fsd connects
# to it through a view of its own, so a restarted fsd, or fsd after a restarted ufsd, connects again.
DISK_SERVICE = 'block/userdata'
DISK_UUID = '0f5ca7d1-5c00-4d15-8000-70686f6e6521'
# dwc3d's SESSION_TAIL_MS: the console stops this long after the session's span.
TAIL_MS = 11_000


def configuration(board, probe_ms, bluetooth=False, fresh_disk=False, source_sha=None, browser='', wifi_check=None,
                  soak_minutes=30, preserve_disk=False, hardware_check=False):
    """init.conf for normal use, or with `probe_ms` for a test session that long under the probe watchdog: the one
    desktop graph (desktop/tools/desktop_graph.py) with the phone's devices (desktop/oscar/platforms/phone.toml).
    `browser` is the launcher's words for the browser's assets (browser_input.launcher_words)."""
    import desktop_graph
    if preserve_disk and (board != 'enchilada' or probe_ms is None or fresh_disk or bluetooth or wifi_check):
        raise ValueError('preserve-disk requires a finite OnePlus 6 probe and excludes fresh-disk')
    if hardware_check and (probe_ms is not None or fresh_disk):
        raise ValueError('hardware-check uses normal deadlines and preserves the existing disk')
    read_only = preserve_disk or hardware_check
    width, height = PANEL[board]['size']
    cutout = PANEL[board]['cutout']
    if probe_ms is None:
        # 0 is no end, to both workers. init has nothing more to do but wait (ten years) for the console to say
        # the host asked for a restart, which is the only thing dwc3d says in normal use.
        usb, session_ms, usb_line = '%usb-stay=1', 0, 'service'
        end = ['wait usbdone 315360000000', 'sleep 300', 'reboot']
    else:
        until = probe_ms + TAIL_MS
        usb, session_ms, usb_line = f'%usb-until-ms={until} %usb-session-ms={probe_ms}', probe_ms, 'native'
        end = [*(['wait btdone 5000'] if bluetooth else []), f'wait usbdone {until + 1000}', 'sleep 300', 'reboot']
    values = {'ufs': ' '.join(UFS), 'modem_files': ' '.join(MODEM_FILES), 'modem': ' '.join(MODEM),
              'disk_fresh': ' %disk-fresh=1' if fresh_disk else ' %disk-preserve=1' if read_only else '', 'usb': ' '.join(USB) + ' ' + usb, 'usb_line': usb_line,
              'session_ms': session_ms, 'touch': ' '.join(TOUCH), 'gauge': ' '.join(GAUGE), 'keys': ' '.join(f'@{name}={name}' for name in KEYS),
              'spmi_owner': spmi.owner_line('spmi-keys', 'spmi-vibra', 'spmi-battery'), 'end': end,
              'cutout': f'{cutout[0]}x{cutout[1]}', 'keyboard_width': width // SCALE, 'keyboard_height': height // SCALE,
              'max_width': width // SCALE - 12, 'max_height': height // SCALE - 28,
              'bt_patch_bytes': BT_FIRMWARE['crbtfw21'][1], 'bt_nvm_bytes': BT_FIRMWARE['crnv21'][1],
              'wifi_check': wifi_check or '', 'soak_minutes': f' %minutes={soak_minutes}' if wifi_check == 'soak' else ''}
    checks = {*(['wifi-check'] if wifi_check else []), *(['soak'] if wifi_check == 'soak' else []),
              *(['hardware-check'] if hardware_check else []),
              # Native charging (qcom-gauged and powerd's charge owner) is the 6T's: its gauge is the one admitted.
              *(['charging'] if board == 'fajita' else [])}
    fonts = ' '.join(f'@module/{name}=file/{name}' for name in FONTS)
    # Nothing is routed beyond the cable, so no Tailscale; Home opens on its own, so no %start.
    # Wi-Fi on every phone image (phone.toml's [features.wifi]): qcom-wland and the modem started at boot.
    conf = desktop_graph.init_conf('phone', source_sha=source_sha or '0' * 40, fonts=fonts,
                                   resources=f'@module/{RESOURCES}=pack',
                                   features={'browser', *([] if preserve_disk else ['wifi']), *checks, *(['bluetooth'] if bluetooth else [])}, values=values,
                                   start='', tailscale=False, launcher_extra=browser, read_only=read_only,
                                   packs=True, toolkit=True)

    if preserve_disk:
        # Never format, even if userdata is unrecognized. fsd verifies the
        # same pinned UUID *before* mounting. ufsd never clears or marks a
        # slot in this mode. Refuse graph drift rather than boot a weaker probe.
        skip = ('service boot-slots ', 'send bootgood ', 'start /bin/busybox sh /etc/linux-root.sh ',
                'service phone-modemd ', 'service modemd ')
        lines = [line for line in conf.splitlines() if not line.startswith(skip)]
        conf = '\n'.join(lines).replace(' %format=1 ', ' ') + '\n'
        fsd = [line.split() for line in lines if line.startswith('service fsd ')]
        if (len(fsd) != 1 or '%uuid=0f5ca7d1-5c00-4d15-8000-70686f6e6521' not in fsd[0]
                or any(w.startswith(('%format=', '%replace=')) for l in conf.splitlines() if l.startswith('service fsd ') for w in l.split())
                or any(w in conf for w in ('%disk-fresh=', '%writable=1', '%modem-start=boot', 'service qcom-wland '))
                or not any(l.startswith('service ufsd ') and '%disk-preserve=1' in l.split() for l in lines)):
            raise ValueError('cannot verify the existing-filesystem-only probe configuration')
    if hardware_check:
        # RAM qualification may read existing userdata. The graph neither
        # formats it nor publishes a successful boot to the slot service.
        lines = []
        for line in conf.splitlines():
            if line.startswith(('service boot-slots ', 'send bootgood ')):
                continue
            if line.startswith('service fsd '):
                line = ' '.join(word for word in line.split() if not word.startswith('%format='))
            if line.startswith('service '):
                line = ' '.join(word for word in line.split() if not word.startswith('%shipped='))
            if line.startswith('service /usr/sbin/dropbear '):
                key = '/tmp/phone-check-hostkey'
                lines.append(f'check /usr/sbin/dropbearkey 0 -t ed25519 -f {key}')
                line = line.removesuffix(' -R') + f' -r {key}'
            if line.startswith('broker '):
                line = ' '.join(word for word in line.split()
                                if not word.startswith(('@bootslotview=', '%rules/boot-slots=')))
            lines.append(line)
        conf = '\n'.join(lines) + '\n'
    return conf


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


# The key root logs in with on each phone, which the Mac keeps across images.
CLIENT_KEYS = {'enchilada': Path.home() / '.config/dross/oneplus-6', 'fajita': Path.home() / '.config/dross/oneplus-6t'}


def client_key(board):
    """The public key root logs in with on this phone (CLIENT_KEYS), made with its private half the first time."""
    key = CLIENT_KEYS[board] / 'phone-client'
    if not key.exists():
        key.parent.mkdir(parents=True, exist_ok=True)
        subprocess.run(['ssh-keygen', '-q', '-t', 'ed25519', '-N', '', '-C', f'dross-{board}-root', '-f', str(key)], check=True)
    return key.with_suffix('.pub')


def packed(names):
    """Those of `names` that the launcher takes from its pack (desktop_graph.launcher_packs) rather than as modules."""
    import desktop_graph
    shipped = ship.app_catalog.platform('phone')
    return [name for name in names if name in shipped.programs - desktop_graph.init_parts(shipped)]


def shell_modules(a, user, desktop, out, built, checks, module, board=None):
    """The optional bundle inventory, before the four loader and init members. The 6T adds its pack gauge's service."""
    return [module(user / 'aarch64-unknown-none/release/dwc3d', 'dwc3d'),
               module(out / 'cargo-spmid/aarch64-unknown-none/release/spmid', 'spmid'),
               module(out / 'cargo-buttonsd/aarch64-unknown-none/release/phone-buttonsd', 'phone-buttonsd'),
               module(out / 'cargo-vibrad/aarch64-unknown-none/release/phone-vibrad', 'phone-vibrad'),
               module(user / 'aarch64-unknown-none/release/qcom-touchd', 'qcom-touchd'),
               *([module(user / 'aarch64-unknown-none/release/qcom-gauged', 'qcom-gauged')] if board == 'fajita' else []),
               module(user / 'aarch64-unknown-none/release/serviced', 'serviced'),
               module(user / 'aarch64-unknown-none/release/tcp6-relay', 'tcp6-relay'),
               module(user / 'aarch64-unknown-none/release/fsd', 'fsd'),
               module(user / 'aarch64-unknown-none/release/powerd', 'powerd'),
               module(built['unixd'], 'unixd'), module(built['unix-netd'], 'unix-netd'),
               f'rootfs.tar={out / "rootfs.tar"}',
               *([module(out / 'cargo-btd/aarch64-unknown-none/release/phone-btd', 'btd'),
                  *[f'{name}={out / name}' for name in BT_FIRMWARE]] if a.bluetooth else []),
               module(user / 'aarch64-unknown-none/release/ufsd', 'ufsd'),
               *([module(user / 'aarch64-unknown-none/release/boot-slots', 'boot-slots')] if not a.hardware_check else []),
               module(user / 'aarch64-unknown-none/release/phone-modemd', 'phone-modemd'),
               module(user / 'aarch64-unknown-none/release/modemd', 'modemd'),
               module(user / 'aarch64-unknown-none/release/qcom-wland', 'qcom-wland'), *checks,
               f'bdwlan={out / "bdwlan.bundle"}',
               # `desktop`: DESKTOP linked against the toolkit, which comes with them; the launcher's in its pack.
               *[module(desktop / name, name) for name in DESKTOP if name not in packed(DESKTOP)],
               module(desktop / TOOLKIT_MODULE, TOOLKIT_MODULE), f'{PROGRAMS_PACK}={out / PROGRAMS_PACK}',
               *[f'{name}={ROOT / "desktop/fonts" / name}' for name in FONTS],
               f'{RESOURCES}={out / RESOURCES}',
               *[f'{name}={path}' for name, (path, _) in GRANTS.items()]]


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
    p.add_argument('--without', action='append', default=[], metavar='PROGRAM',
                   help="leave a program of the table out of the image, with the files the launcher grants it: ABL takes "
                        "at most 83.49 MiB of kernel and ramdisk (phone/mkboot.py); ship.py puts it on the running phone")
    p.add_argument('--fresh-disk', action='store_true',
                   help="a test image whose disk starts empty: ufsd clears the userdata partition's file system "
                        'at boot and fsd formats it anew; everything on the disk is lost, at every boot of this image')
    p.add_argument('--preserve-disk', action='store_true', help='finite OnePlus 6 probe: only mount the existing Oscar filesystem; no format, Android replacement, or boot slot marking')
    p.add_argument('--authorized-key', type=Path, metavar='PUB',
                   help="the public key root logs in with (default: the phone's own in ~/.config/dross/oneplus-6{,t})")
    p.add_argument('--wifi-check', choices=['read', 'cycle', 'power', 'soak'],
                   help="run wifi-control-check on the Wi-Fi service, as hallow's images do; soak adds back-to-back HTTPS "
                        'downloads over Wi-Fi for --soak-minutes (save a network first: desktop/tools/wifi-test-network.py)')
    p.add_argument('--soak-minutes', type=int, default=30)
    p.add_argument('--probe', type=int, metavar='SESSION_MS',
                   help='a test image: the probe watchdog, a USB session this long (10000..600000), then a reboot')
    p.add_argument('--hardware-check', action='store_true',
                   help='RAM trial with a touch-driven button, slider and vibration check on read-only userdata')
    browser_input.add_arguments(p, 'aarch64')
    a = p.parse_args()
    browser_input.resolve(p, a, 'aarch64', program=False)
    global APPS, DESKTOP, GRANTS, CARGO_APPS
    if unknown := set(a.without) - set(APPS):
        p.error(f'--without: not in the image: {sorted(unknown)}')
    APPS = [name for name in APPS if name not in a.without]
    CARGO_APPS = [name for name in CARGO_APPS if name not in a.without]
    DESKTOP = [*CORE, *[name for name in CARGO_APPS if name not in CORE]]
    GRANTS = {name: grant for name, grant in GRANTS.items()
              if not any(grant[1].startswith(f'grant/{left}/') for left in a.without)}
    if a.probe is not None and not 10_000 <= a.probe <= 600_000:
        p.error('--probe must be 10000..600000: the kernel refuses a longer USB session')
    if a.hardware_check and (a.probe is not None or a.fresh_disk):
        p.error('--hardware-check uses normal deadlines and preserves the existing disk')
    out, record = a.out.resolve(), a.record.resolve()
    if out.exists() or record.exists():
        p.error('fresh --out and --record required; never replace an artifact that was booted')
    if a.preserve_disk and (a.fresh_disk or a.probe is None):
        p.error('--preserve-disk requires --probe and excludes --fresh-disk')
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
        p.error(f"no touch shell for {board}: qcom-touchd knows the 6's and 6T's sensors only")
    inputs['authorized-key'] = (a.authorized_key or client_key(board)).resolve()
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
    (out / 'input.conf').write_text(configuration(board, a.probe, bool(a.bluetooth), a.fresh_disk, head,
                                                  browser_input.launcher_words(), a.wifi_check, a.soak_minutes,
                                                  preserve_disk=a.preserve_disk, hardware_check=a.hardware_check))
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
        run([*cargo, '-p', 'qcom-touchd', '--features', 'native', '--bin', 'qcom-touchd', '--target-dir', str(user)])
        run([*cargo, '-p', 'qcom-gauged', '--features', 'native', '--bin', 'qcom-gauged', '--target-dir', str(user)])
        run([*cargo, '-p', 'dross-serviced', '--target-dir', str(user)])
        run([*cargo, '-p', 'tcp6-relay', '--bin', 'tcp6-relay', '--target-dir', str(user)])
        run([*cargo, '-p', 'fsd', '--bin', 'fsd', '--target-dir', str(user)])
        run([*cargo, '-p', 'powerd', '--bin', 'powerd', '--target-dir', str(user)])
        # BusyBox, Dropbear and root's authorized key; the phone makes its host key itself.
        import stage_unix
        stage_unix.stage(unix, out, inputs['authorized-key'])
        run([*cargo, '-p', 'ufsd', '--features', 'native', '--bin', 'ufsd', '--target-dir', str(user)])
        if not a.hardware_check:
            run([*cargo, '-p', 'boot-slots', '--features', 'native', '--bin', 'boot-slots', '--target-dir', str(user)])
        run([*cargo, '-p', 'phone-modemd', '--features', 'native', '--bin', 'phone-modemd', '--target-dir', str(user)])
        run([*cargo, '-p', 'modemd', '--features', 'native', '--bin', 'modemd', '--target-dir', str(user)])
        run([*cargo, '-p', 'qcom-wland', '--features', 'native', '--bin', 'qcom-wland', '--target-dir', str(user)])
        checks = []
        if a.wifi_check:
            run([*cargo, '-p', 'oscar-wifi-control', '--features', 'native', '--bin', 'wifi-control-check', '--target-dir', str(user)])
            checks.append(module(user / 'aarch64-unknown-none/release/wifi-control-check', 'wifi-control-check'))
        if a.wifi_check == 'soak':
            tools = ROOT / 'desktop/tools'
            run([*cargo, '--manifest-path', 'desktop/Cargo.toml', '--target-dir', str(out / 'cargo-desktop'), '-p', 'oscar-tls',
                 '--features', 'check', '--bin', 'tls-download-check'],
                CC_aarch64_unknown_none=str(tools / 'cc-native-aarch64'), AR_aarch64_unknown_none=str(tools / 'ar-native'))
            checks.append(module(out / 'cargo-desktop/aarch64-unknown-none/release/tls-download-check', 'tls-download-check'))
            # proof.ovh.net's roots (ISRG Root X1/X2), as hallow's soak has them.
            checks.append(f'tls-roots.pem={ROOT / "desktop/webb3/ca/roots.pem"}')
        run([sys.executable, str(REPO / 'driver/wcn3990/tools/pack-board-data.py'), '--source', str(a.board_dir.resolve()),
             '--out', str(out / 'bdwlan.bundle')])
        import desktop_graph
        (out / RESOURCES).write_bytes(desktop_graph.resources_pack())
        # The session's programs and the apps in one cargo invocation, linked against one shared toolkit.
        import toolkit
        linked = out / 'toolkit'

        def logged(command, **options):
            commands.append(command)
            return subprocess.run(command, stdout=log, stderr=subprocess.STDOUT, **options)
        toolkit.build('aarch64', {**{name: list(RECIPES[name][0]) for name in RECIPES}, **OWN}, linked,
                      {**env, **BUILD_ENV}, logged)
        (out / PROGRAMS_PACK).write_bytes(desktop_graph.launcher_packs(
            'phone', {name: linked / name for name in packed(DESKTOP)})[PROGRAMS_PACK])
        desktop = out / 'cargo-desktop'
        if a.hardware_check:
            run([*cargo, '--manifest-path', 'desktop/Cargo.toml', '--target-dir', str(desktop),
                 '-p', 'oscar-ui-native', '--features', 'phone-check', '--bin', 'oscar-phone-check'])
            checks.append(module(desktop / 'aarch64-unknown-none/release/oscar-phone-check', 'oscar-phone-check'))
        run([*cargo, '--manifest-path', 'user/qcom-pmic/Cargo.toml', '--features', 'native', '--bin', 'spmid',
             '--target-dir', str(out / 'cargo-spmid')])
        run([*cargo, '--manifest-path', 'user/phone-buttonsd/Cargo.toml', '--target-dir', str(out / 'cargo-buttonsd')])
        run([*cargo, '--manifest-path', 'user/phone-vibrad/Cargo.toml', '--features', 'native', '--bin', 'phone-vibrad',
             '--target-dir', str(out / 'cargo-vibrad')])
        if a.bluetooth:
            run([*cargo, '--manifest-path', 'user/phone-btd/Cargo.toml', '--bin', 'phone-btd',
                 '--target-dir', str(out / 'cargo-btd')])
        modules = shell_modules(a, user, linked, out, built, checks, module, board)
        boot_display = ([] if a.hardware_check else
                        ['--boot-display', str(desktop_graph.write_boot_display('phone', out))])
        run([sys.executable, 'phone/build_enchilada.py', '--stock-dtb', str(inputs['stock']),
             '--mainline-dtb', str(inputs['mainline']), '--out', str(out), '--config', str(out / 'input.conf'),
             *[x for m in modules for x in ('--module', m)], *boot_display,
             *(['--normal-use'] if a.probe is None else ['--probe-watchdog', '--usb-session-ms', str(a.probe)])],
            CARGO_TARGET_DIR=str(out / 'cargo'))
    image = out / f'dross-{board}.img'
    names = [f'dross-{board}.img', f'dross-{board}.dtb', 'dross.Image', 'init.elf', 'init.conf', 'native.bundle',
             'dwc3d.elf', 'qcom-touchd.elf', 'serviced.elf', 'ufsd.elf', 'phone-modemd.elf', 'modemd.elf',
             *(['oscar-phone-check.elf'] if a.hardware_check else ['boot-slots.elf']),
             'qcom-wland.elf', 'bdwlan.bundle', 'spmid.elf', 'phone-buttonsd.elf', 'phone-vibrad.elf',
             'tcp6-relay.elf', 'fsd.elf', 'powerd.elf', 'unixd.elf', 'unix-netd.elf', 'rootfs.tar',
             *[f'{name}.elf' for name in DESKTOP if name not in packed(DESKTOP)], f'{TOOLKIT_MODULE}.elf', PROGRAMS_PACK,
             *(['btd.elf', *BT_FIRMWARE] if a.bluetooth else []), *(['qcom-gauged.elf'] if board == 'fajita' else [])]
    result = {
        'board': board, 'base_commit': head, 'worktree_clean': clean and git('rev-parse', 'HEAD') == head
        and git('status', '--porcelain') == '',
        'time_started_ns': began, 'time_finished_ns': time.time_ns(),
        'mode': ('normal use: no session and no end' if a.probe is None else f'probe: USB session of {a.probe} ms')
                + ('; existing Oscar disk only; no format or slot mark' if a.preserve_disk else '')
                + ('; fresh disk: userdata cleared and formatted at every boot' if a.fresh_disk else '')
                + ('; hardware check: read-only userdata' if a.hardware_check else ''),
        'panel': PANEL[board], 'scale': SCALE, 'config': (out / 'input.conf').read_text(),
        'inputs': {k: {'path': str(f), 'bytes': f.stat().st_size, 'sha256': sha(f)} for k, f in inputs.items()},
        'fonts': {name: sha(ROOT / 'desktop/fonts' / name) for name in FONTS},
        'artifacts': {n: {'bytes': (out / n).stat().st_size, 'sha256': sha(out / n)} for n in names},
        'commands': commands, 'toolchain': subprocess.check_output(['rustc', '-vV'], text=True),
        'scope': 'CPU oscar-windowd on the firmware framebuffer, %mobile=1 at scale 3 with the notch as %cutout; '
                 'qcom-touchd as a service with touch power profile 4, I2C12, its interrupt and the five touch pins, '
                 'writing to the seat; phone-buttonsd with the read-only keys endpoint and slider pin pages, through '
                 'oscar-touch-seat to the seat; phone-vibrad with the bounded vibration endpoint, serving vibration/control; '
                 'powerd with the three read-only PMIC battery grants; the status tray reading the battery from powerd; '
                 'ufsd, the one owner of UFS, with the UFS lease, registers and Apps/UFS domain, as an init service; '
                 'dwc3d as the USB console and network with USB power profile 7, '
                 "its SMMU bank beside ufsd's domain; unixd with BusyBox and Dropbear, "
                 'unix-netd at 169.254.64.2 and tcp6-relay to port 22; phone-modemd, which reads the modem firmware '
                 'from the active '
                 "slot's modem partition through ufsd's block/modem, with the NV snapshot from ufsd; modemd, which "
                 'boots the modem at boot (%modem-start=boot), serves location/control and the QRTR endpoint; '
                 'qcom-wland, the Wi-Fi owner, a client of that endpoint for WLFW, which takes the copy engines once WLAN '
                 'is in mission mode and joins networks saved in Settings. '
                 + ('The hardware watchdog is not armed; guarded operations keep their deadlines against a counter the '
                    'kernel renews. Nothing ends the boot but a restart (usb_console.py --restart, or hold power about '
                    '12 s). ' if a.probe is None else
                    'A USB session feeds the probe watchdog while a host drives the bus; reboot at the end. ')
                 + ('btd with power profile 8, serving bluetooth/control with Bluetooth off until Settings asks. '
                    if a.bluetooth else '')
                 + ('Phone hardware check observes the input worker and uses the scoped vibration service. '
                    'Userdata is read-only and the graph does not mark the slot successful. '
                    if a.hardware_check else
                    'ufsd opens existing Oscar userdata only and fsd mounts it read-only. '
                    if a.preserve_disk else
                    'The phone\'s userdata partition (LUN 0, the last partition, whole) as the disk for people\'s files '
                    'and shipped programs, served by ufsd: READ(10), WRITE(10) and SYNCHRONIZE CACHE inside its GPT '
                    'extent only. The first time, Android\'s f2fs or ext4 there has its first 16 blocks zeroed, and fsd '
                    "formats it. Elsewhere UFS is read only but for boot_<slot>'s successful bit on LUN 4: the GPT, the "
                    'modem partition and the NV snapshot. ')
                 + 'No GPU.',
        'without': a.without,
        'unverified': ['the cutout estimate']
        + (['the deadline guard on the phone: touch, keys and battery reads for minutes with the cable out',
            'the power-key reset as the way out (the PON registers say 10.3 s then 2 s; not tried under Dross)',
            'dwc3d across an unplug and a replug',
            'fsd on the userdata partition and ship.py against a phone; the clean unmount at restart'] if a.probe is None else []),
    }
    record.parent.mkdir(parents=True, exist_ok=True)
    record.write_text(json.dumps(result, indent=1) + '\n')
    print(json.dumps({'image': str(image), 'bytes': image.stat().st_size, 'sha256': sha(image),
                      'record': str(record), 'clean': result['worktree_clean']}, indent=1))
    if not a.hardware_check:
        print(f'once the phone is up, put what it keeps on its disk (the browser, Python, the Linux root) there: python3 dross/desktop/tools/ship.py '
              f"--host 'fe80::64:72ff:fe6f:7373%enN' --key {inputs['authorized-key'].with_suffix('')} --missing")
    print('no phone commands were run')


if __name__ == '__main__':
    main()
