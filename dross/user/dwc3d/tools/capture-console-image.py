#!/usr/bin/env python3
"""Build the USB console boot image and record every linked source; no phone commands.

The image takes UFS power and installs its Apps SMMU domain (UFS is never used), then dwc3d takes the
kernel's USB power profile (7), the controller's private Apps SMMU bank for stream 0x740 and
non-cacheable DMA memory, sets up the dwc3-qcom wrapper, attaches the DWC3, writes the handed tree's
QUSB2 sequence and starts a high-speed CDC-ACM device (1209:0002). Once a host program opens the
port it sends the kernel log, from the oldest record kept, as text. At --until-ms on the boot clock
it leaves the bus and exits, and init reboots before the probe watchdog's bark. Inputs are the
board DTBs, read from results/; outputs go to --out under target/.

With --unix (plan stage 3) the console runs beside Unix: unixd with a root archive from
phone/stage_unix.py, unix-netd with no transport (loopback only), Dropbear on 127.0.0.1:22 and a
bounded dbclient check. init waits for the console to leave the bus before it reboots.
"""
import argparse
import hashlib
import json
import os
import shlex
import shutil
import subprocess
import sys
import time
from pathlib import Path

p = argparse.ArgumentParser(description=__doc__)
p.add_argument('--stock', type=Path, required=True, help='stock appended DTB')
p.add_argument('--mainline', type=Path, required=True, help='mainline enchilada or fajita DTB; it names the board')
p.add_argument('--out', type=Path, required=True)
p.add_argument('--record', type=Path, required=True)
p.add_argument('--until-ms', type=int, default=12000, help='boot-clock time at which the console stops (at most 13000)')
p.add_argument('--unix', type=Path, help="this checkout's unix/target/aarch64, from unix/build.py --arch aarch64")
p.add_argument('--network', action='store_true',
               help='with --unix (plan stage 6): the USB device also carries CDC-ECM to unix-netd at 169.254.64.2/16')
p.add_argument('--session-ms', type=int,
               help='with --network: a USB session this long (/chosen dross,usb-session-ms, at most 600000): the kernel '
                    'feeds the probe watchdog while the host frames move, tcp6-relay takes ssh on the phone\'s IPv6 '
                    'link-local address, and the console runs until 11 s after the span')
p.add_argument('--ufs-check', choices=['nv-inventory', 'gpt-survey', 'gpt-dross', 'wifi-gate', 'modem-partition', 'adsp-start', 'amp-probe', 'tone',
                                      'battery'],
               help='a UFS check run by dwc3d once the console is up, on the Apps/UFS domain dwc3d installs, so its '
                    'lines reach the host even if it fails: nv-inventory, the LUN5 GPT report; gpt-survey, every LUN\'s GPT read-only (ufsd::survey); gpt-dross, Dross\'s partition carved from the end of userdata on LUN 0 (ufsd::gpt_edit, the only GPT write), with --gpt-*; wifi-gate, the RMTFS '
                    'seal, MSS start, WLFW to FW_READY and a WLAN scan (ufsd::rfsa), on its own thread; adsp-start, '
                    'the ADSP start of capture-start-image.py (power, PAS1, load, auth, ready, APR GET_STATE), on its '
                    'own thread; amp-probe, that ADSP start, then the 6T TFA9894 revision read with the amplifier left '
                    'in reset; tone, that ADSP start, then the kernel\'s fixed speaker test tone; battery, three '
                    'read-only samples of the PMI8998 fuel gauge and charger (driver/pmi8998-battery)')
# The Wi-Fi gate's firmware, as capture-rfsa-image.py takes it: the board's own OTA files.
for name in ['mba', 'bundle', 'wlan']:
    p.add_argument('--' + name, type=Path, help='with --ufs-check wifi-gate: mba.mbn, modem.bundle (pack-modem.py), '
                   'wlanmdsp.mbn')
p.add_argument('--board-dir', type=Path, help='with --ufs-check wifi-gate: the bdwlan.* files of BOARD-DATA.json')
p.add_argument('--adsp', type=Path, help='with --ufs-check adsp-start, amp-probe or tone: the directory with adsp.mdt and '
               'adsp.b02..b13')
p.add_argument('--gpt-lun-blocks', type=int, help="with --ufs-check gpt-dross: LUN 0's size in 4096-byte blocks, as surveyed")
p.add_argument('--gpt-userdata', help='with --ufs-check gpt-dross: FIRST-LAST, userdata now, inclusive, as surveyed')
p.add_argument('--gpt-take', type=int, help='with --ufs-check gpt-dross: blocks taken from the end of userdata for dross')
a = p.parse_args()
gpt_args = [a.gpt_lun_blocks, a.gpt_userdata, a.gpt_take]
if (a.ufs_check == 'gpt-dross') != all(v is not None for v in gpt_args) or any(v is not None for v in gpt_args) and a.ufs_check != 'gpt-dross':
    raise SystemExit('--ufs-check gpt-dross takes --gpt-lun-blocks, --gpt-userdata and --gpt-take, and only it does')
wifi = a.ufs_check == 'wifi-gate'
# modem-partition: the Wi-Fi gate's grants and board data, with the MBA, modem and wlanmdsp read from the phone's
# own modem partition and sealed (ufsd::modem_load), never packed here.
partition = a.ufs_check == 'modem-partition'
if wifi != all(getattr(a, n) is not None for n in ['mba', 'bundle', 'wlan']) or (wifi or partition) != (a.board_dir is not None):
    raise SystemExit('--ufs-check wifi-gate takes --mba, --bundle, --wlan and --board-dir, modem-partition only '
                     '--board-dir, and no other check takes them')
if (a.ufs_check in ('adsp-start', 'amp-probe', 'tone')) != (a.adsp is not None):
    raise SystemExit('--ufs-check adsp-start, amp-probe and tone take --adsp, and only they do')
if a.ufs_check and a.unix:
    raise SystemExit('--ufs-check runs beside the plain console, not --unix')
if a.network and not a.unix:
    raise SystemExit('--network needs --unix')
if a.session_ms is not None:
    # A console-only session (--ufs-check) is fed by the host's frames on the link alone, with no network function.
    if not (a.network or a.ufs_check) or not 10_000 <= a.session_ms <= 600_000:
        raise SystemExit('--session-ms needs --network or --ufs-check, and 10000..600000 ms')
    # dwc3d's SESSION_TAIL_MS: the last pet is up to 2 s before the span ends and the bark 15 s after it.
    a.until_ms = a.session_ms + 11_000
elif not 3000 <= a.until_ms <= 13000:
    raise SystemExit('--until-ms must leave the console time to run and stop before the 15 s bark')
root = Path(__file__).resolve().parents[4]
out, record = a.out.resolve(), a.record.resolve()
if out.exists() or record.exists():
    raise SystemExit('Fresh --out and --record required; never replace an artifact that was booted')
sha = lambda f: hashlib.sha256(f.read_bytes()).hexdigest()


def describe(f):
    try:
        name = str(f.relative_to(root))
    except ValueError:
        name = str(f)
    return {'path': name, 'bytes': f.stat().st_size, 'sha256': sha(f)}


def deps(base):
    rows = set()
    for d in base.rglob('*.d'):
        for line in d.read_text().replace('\\\n', '').splitlines():
            if ': ' not in line or line.startswith('#'):
                continue
            for token in shlex.split(line.split(': ', 1)[1]):
                f = Path(token)
                f = f if f.is_absolute() else root / 'dross' / f
                if f.is_file():
                    rows.add(f.resolve())
    return rows


# crates.io sources are pinned by the Cargo.lock checksums recorded under metadata.
registry = Path(os.environ.get('CARGO_HOME', Path.home() / '.cargo')).resolve() / 'registry'


def source(f):
    return not (any(f.is_relative_to(root / b) for b in ['target', 'dross/target', 'driver/target', 'dross/unix/target',
                                                                       'dross/netstack3/target'])
                or f.is_relative_to(registry) or f.is_relative_to(out))


possible = set()
for base in [root / 'dross', root / 'driver']:
    for directory, ds, names in os.walk(base):
        ds[:] = [d for d in ds if d not in ['target', '.git', 'vendor', 'node_modules']]
        for name in names:
            f = Path(directory) / name
            if f.suffix in ['.rs', '.S', '.s', '.ld', '.toml', '.lock', '.py', '.c', '.h', '.json', '.txt', '.conf']:
                possible.add(f.resolve())
metadata = set()
for f in possible:
    for parent in f.parents:
        if (parent / 'Cargo.toml').is_file():
            metadata.add((parent / 'Cargo.toml').resolve())
            break
for f in [root / 'dross/Cargo.lock', root / 'driver/Cargo.lock', root / 'dross/.cargo/config.toml',
          root / '.cargo/config.toml', Path.home() / '.cargo/config.toml']:
    if f.is_file():
        metadata.add(f.resolve())
metadata.update(root / n for n in ['dross/phone/build_enchilada.py', 'dross/phone/enchilada_dtb.py', 'dross/phone/fdt.py',
                                   'dross/phone/mkboot.py', 'dross/phone/abl_sim.py', 'dross/aarch64/image.py',
                                   'dross/rv64/module.py', 'dross/rv64/pack.py'])
metadata.add(Path(__file__).resolve())
metadata.add(root / 'driver/qcom-audio/tools/adsp_pins.py')
# apple-pmgr's build script embeds the commit, and pcid links it: the checkout's HEAD and branch ref files are inputs.
# They name the commit rather than hold source, so they are checked for change but not against the Unix binaries' age.
git_files = set()
branch = subprocess.run(['git', '-C', str(root), 'symbolic-ref', '-q', 'HEAD'], capture_output=True, text=True).stdout.strip()
for name in ['HEAD'] + ([branch] if branch else []):
    f = Path(subprocess.run(['git', '-C', str(root), 'rev-parse', '--path-format=absolute', '--git-path', name],
                            capture_output=True, text=True, check=True).stdout.strip())
    if f.is_file():
        git_files.add(f.resolve())
metadata.update(git_files)
possible.update(metadata)
before = {f: describe(f) for f in possible}
inputs = {'stock': a.stock.resolve(), 'mainline': a.mainline.resolve()}
if wifi:
    inputs.update({'mba': a.mba.resolve(), 'bundle': a.bundle.resolve(), 'wlan': a.wlan.resolve()})
if wifi or partition:
    for row in json.loads((root / 'driver/wcn3990/BOARD-DATA.json').read_text())['files']:
        inputs['board/' + row['file']] = (a.board_dir / row['file']).resolve()
adsp = a.ufs_check in ('adsp-start', 'amp-probe', 'tone')
if adsp:
    inputs.update({n: (a.adsp / n).resolve() for n in ['adsp.mdt'] + [f'adsp.b{i:02}' for i in range(2, 14)]})
unix = a.unix.resolve() if a.unix else None
if unix:
    if unix != (root / 'dross/unix/target/aarch64').resolve():
        raise SystemExit("--unix must be this checkout's unix/target/aarch64")
    # Built from the pinned sources in unix/build.py; recorded by hash, with the build's manifest.
    inputs.update({'unixd': unix / 'kernel/aarch64-unknown-none/release/unixd',
                   'unix-netd': unix / 'native/aarch64-unknown-none/release/unix-netd',
                   'busybox': unix / 'src/busybox-1.37.0/busybox_unstripped',
                   'busybox.links': unix / 'src/busybox-1.37.0/busybox.links',
                   'dropbear': unix / 'src/dropbear-2026.94/dropbear',
                   'dropbearconvert': unix / 'src/dropbear-2026.94/dropbearconvert',
                   'dbclient': unix / 'src/dropbear-2026.94/dbclient',
                   'unix-build-manifest': unix / 'build-manifest.json'})
input_before = {k: describe(f) for k, f in inputs.items()}
if adsp:
    sys.path.insert(0, str(root / 'driver/qcom-audio/tools'))
    from adsp_pins import PINNED
    if input_before['adsp.mdt']['sha256'] not in PINNED:
        raise SystemExit('adsp.mdt does not match a pinned OEM metadata')
out.mkdir(parents=True)
shutil.copyfile(inputs['stock'], out / 'stock-input.dtb')
shutil.copyfile(inputs['mainline'], out / 'mainline-input.dtb')
sys.path.insert(0, str(root / 'dross/phone'))
import enchilada_dtb, fdt  # noqa: E401,E402
board = enchilada_dtb.board(fdt.parse((out / 'mainline-input.dtb').read_bytes()))
# init take_ends resolves @SOURCE=DESTINATION from init's own handles and %KEY=$VALUE from its values.
args = ['@resource/qcom-ufs-power=resource/qcom-ufs-power', '@resource/qcom-ufs-dma=resource/qcom-ufs-dma',
        '%qcom-ufs-dma-group=$qcom-ufs-dma-group', '@resource/qcom-usb-power=resource/qcom-usb-power',
        '@resource/qcom-usb-dma=resource/qcom-usb-dma', '%qcom-usb-dma-group=$qcom-usb-dma-group',
        '@resource/qcom-usb-core=resource/qcom-usb-core', '@resource/qcom-usb-qscratch=resource/qcom-usb-qscratch',
        '@resource/qcom-usb-phy=resource/qcom-usb-phy', '%qcom-usb-phy-seq=$qcom-usb-phy-seq',
        '@resource/system=resource/system', f'%usb-until-ms={a.until_ms}']
if a.session_ms is not None:
    args.append(f'%usb-session-ms={a.session_ms}')
if a.ufs_check:
    # The UFS lease, and so the Apps/UFS domain, stays with the process that takes it first: dwc3d runs the check.
    args += ['@resource/qcom-ufs-regs=resource/qcom-ufs-regs', '%qcom-ufs-dma-granule=$qcom-ufs-dma-granule',
             f'%ufs-check={a.ufs_check}']
if wifi or partition:
    # As capture-rfsa-image.py gives them to its checker, here to dwc3d, which runs the same flow.
    args += ['@resource/qcom-rmtfs-publisher=resource/qcom-rmtfs-publisher',
             '%qcom-rmtfs-publisher-schema=$qcom-rmtfs-publisher-schema',
             '%qcom-rmtfs-snapshot-bytes=$qcom-rmtfs-snapshot-bytes', '@resource/qcom-mss-power=resource/qcom-mss-power',
             '@resource/qcom-mss-start=resource/qcom-mss-start',
             '@resource/qcom-wlfw-discovery=resource/qcom-wlfw-discovery', '@module/bdwlan=firmware/bdwlan']
if wifi:
    args += ['@module/mba=firmware/mba', '@module/modem=firmware/modem-bundle', '@module/wlan=firmware/wlanmdsp']
    for key, name in [('mba', 'mba.mbn'), ('bundle', 'modem.bundle'), ('wlan', 'wlanmdsp.mbn')]:
        shutil.copyfile(inputs[key], out / name)
if a.ufs_check == 'gpt-dross':
    import uuid
    # A fresh unique GUID for the new entry, kept in the record (and so in results/).
    args += [f'%gpt-lun-blocks={a.gpt_lun_blocks}', f'%gpt-userdata={a.gpt_userdata}', f'%gpt-take={a.gpt_take}',
             f'%gpt-unique={uuid.uuid4()}']
if a.ufs_check == 'battery':
    # The three PMIC read grants the battery reads lie in (driver/pmi8998-battery GRANTS); no control grant.
    args += [f'@resource/{n}=resource/{n}' for n in ['qcom-pmic-revid-read', 'qcom-pmic-charger-read', 'qcom-pmic-fg-read']]
if adsp:
    # As capture-start-image.py gives them to phone-adsp-startcheck.
    args += ['@resource/qcom-adsp-power=resource/qcom-adsp-power',
             '@resource/qcom-adsp-prepare=resource/qcom-adsp-prepare',
             '@resource/qcom-adsp-start=resource/qcom-adsp-start', '@module/adsp-mdt=mdt', '@module/adsp-loads=loads']
    shutil.copyfile(inputs['adsp.mdt'], out / 'adsp.mdt')
# dwc3d stops itself at --until-ms; the check timeout only backs that up. The final sleep leaves its last
# screen lines up before the reboot, which still comes before the bark (15 s after arming, later than t=0).
if unix:
    import sys
    sys.path.insert(0, str(root / 'dross/phone'))
    import stage_unix
    stage_unix.stage(unix, out)
    for name in ['unixd', 'unix-netd']:
        shutil.copyfile(inputs[name], out / name)
    # The console starts first and runs beside the rest; dwc3d signals `usbdone` when it has left the bus, and init
    # waits for that before the reboot. Every wait and check is bounded so the reboot still precedes the bark.
    # With the network, dwc3d and netd share an OETH channel and netd takes the phone's fixed link-local address
    # (plan section 6): no gateway, nothing routed beyond the cable.
    ethernet = ('@ethernet=ethernet ', '@ethernet=ethernet %ip=169.254.64.2 %prefix=16 ') if a.network else ('', '')
    (out / 'input.conf').write_text(
        'channel usbdone\nchannel netready\n' + ('channel ethernet\n' if a.network else '')
        + ('channel tcp6\n' if a.session_ms is not None else '') + 'netservice netservice\n'
        'native dwc3d @usbdone=done ' + ethernet[0] + ' '.join(args) + '\n'
        'native unix-netd ' + ethernet[1] + '@netservice=service @netready=ready'
        + (' @tcp6=native/network' if a.session_ms is not None else '') + '\n'
        'wait netready 3000\n'
        + ('native tcp6-relay @tcp6=network %port=22\n' if a.session_ms is not None else '') +
        'start /bin/busybox sh /etc/phone-sshd.sh\n'
        'check-timeout 7000\ncheck /bin/busybox 0 sh /etc/phone-ssh-check.sh\n'
        f'wait usbdone {a.until_ms + 1000}\nsleep 300\nreboot\n')
else:
    (out / 'input.conf').write_text(f'check-timeout {a.until_ms + 1500}\nnative-check dwc3d 0 ' + ' '.join(args)
                                    + '\nsleep 500\nreboot\n')
env = dict(os.environ, CARGO_NET_OFFLINE='true')
commands = []
began = time.time_ns()
with (out / 'build.log').open('w') as log:
    def run(cmd, cwd, **extra):
        commands.append({'cwd': str(cwd.relative_to(root)), 'command': cmd})
        subprocess.run(cmd, cwd=cwd, env=dict(env, **extra), stdout=log, stderr=subprocess.STDOUT, check=True)
    run(['cargo', 'build', '--offline', '--locked', '--release', '--target', 'aarch64-unknown-none', '-p', 'dwc3d',
         '--features', 'native', '--bin', 'dwc3d', '--target-dir', str(out / 'cargo-dwc3d')], root / 'dross')
    run(['python3', 'rv64/module.py', str(out / 'cargo-dwc3d/aarch64-unknown-none/release/dwc3d'),
         str(out / 'dwc3d.elf')], root / 'dross')
    extra = []
    if adsp:
        run(['cargo', 'run', '--offline', '--locked', '--release', '-p', 'qcom-audio', '--example', 'adsp_load',
             '--target-dir', str(out / 'cargo-driver'), '--', str(a.adsp.resolve()), str(out)], root / 'driver')
        (out / 'rust-staged.bin').unlink()  # a host staging copy; the example already compared it
        if sha(out / 'adsp-loads.bin') != PINNED[input_before['adsp.mdt']['sha256']]:
            raise SystemExit('LOAD bundle differs from the one pinned for this adsp.mdt')
        extra += ['--module', 'adsp-mdt=' + str(out / 'adsp.mdt'), '--module', 'adsp-loads=' + str(out / 'adsp-loads.bin')]
    if wifi or partition:
        run(['python3', str(root / 'driver/wcn3990/tools/pack-board-data.py'), '--source', str(a.board_dir.resolve()),
             '--out', str(out / 'bdwlan.bundle')], root / 'dross')
        extra += ['--module', 'bdwlan=' + str(out / 'bdwlan.bundle')]
    if wifi:
        extra += ['--module', 'mba=' + str(out / 'mba.mbn'), '--module', 'modem=' + str(out / 'modem.bundle'),
                  '--module', 'wlan=' + str(out / 'wlanmdsp.mbn')]
    if a.session_ms is not None and not a.network:
        extra += ['--usb-session-ms', str(a.session_ms)]
    if a.session_ms is not None and a.network:
        run(['cargo', 'build', '--offline', '--locked', '--release', '--target', 'aarch64-unknown-none', '-p', 'tcp6-relay',
             '--bin', 'tcp6-relay', '--target-dir', str(out / 'cargo-dwc3d')], root / 'dross')
        run(['python3', 'rv64/module.py', str(out / 'cargo-dwc3d/aarch64-unknown-none/release/tcp6-relay'),
             str(out / 'tcp6-relay.elf')], root / 'dross')
        extra += ['--module', 'tcp6-relay=' + str(out / 'tcp6-relay.elf'), '--usb-session-ms', str(a.session_ms)]
    if unix:
        extra += ['--module', 'unixd=' + str(out / 'unixd'), '--module', 'unix-netd=' + str(out / 'unix-netd'),
                  '--module', 'rootfs.tar=' + str(out / 'rootfs.tar')]
    run(['python3', 'phone/build_enchilada.py', '--stock-dtb', str(out / 'stock-input.dtb'),
         '--mainline-dtb', str(out / 'mainline-input.dtb'), '--out', str(out), '--config', str(out / 'input.conf'),
         '--module', 'dwc3d=' + str(out / 'dwc3d.elf'), '--probe-watchdog', *extra], root / 'dross',
        CARGO_TARGET_DIR=str(out / 'cargo'))
shutil.copyfile(out / 'cargo/aarch64-unknown-none-softfloat/release/dross', out / 'kernel.elf')
graphs, unknown, changed = {}, [], []
bases = [('kernel', out / 'cargo/aarch64-unknown-none-softfloat'), ('init', out / 'cargo/aarch64-unknown-none'),
         ('build', out / 'cargo/release'), ('dwc3d', out / 'cargo-dwc3d/aarch64-unknown-none')]
if unix:
    bases += [('unixd', unix / 'kernel/aarch64-unknown-none'),
              ('unix-netd', root / 'dross/netstack3/target/service-build/aarch64/aarch64-unknown-none')]
for label, base in bases:
    rows = []
    for f in sorted(deps(base)):
        if not source(f):
            continue
        row = describe(f)
        rows.append(row)
        if f not in before:
            unknown.append(row)
        elif row != before[f]:
            changed.append(row)
    graphs[label] = rows
    # unixd and unix-netd come prebuilt from unix/build.py: one older than a source in its graph wasn't built from
    # what this record lists (a rebase can do that), so it is refused too.
    binary = {'unixd': inputs.get('unixd'), 'unix-netd': inputs.get('unix-netd')}.get(label)
    if binary is not None:
        newer = [row for row in rows if (root / row['path']).resolve() not in git_files
                 and (root / row['path']).stat().st_mtime > binary.stat().st_mtime]
        for row in newer:
            changed.append(dict(row, stale_binary=label))
for f in metadata:
    if describe(f) != before[f]:
        changed.append(describe(f))
for k, f in inputs.items():
    if describe(f) != input_before[k]:
        changed.append(describe(f))
names = ['kernel.elf', 'dross.Image', 'init.elf', f'dross-{board}.dtb', 'dwc3d.elf', 'input.conf', 'init.conf',
         'native.bundle', f'dross-{board}.img', 'build.log'] + (['unixd', 'unix-netd', 'rootfs.tar'] if unix else []) \
        + (['tcp6-relay.elf'] if a.session_ms is not None and a.network else []) \
        + (['mba.mbn', 'modem.bundle', 'wlanmdsp.mbn'] if wifi else []) + (['bdwlan.bundle'] if wifi or partition else []) \
        + (['adsp.mdt', 'adsp-loads.bin'] if adsp else [])
artifacts = {n: describe(out / n) for n in names}
git = lambda *c: subprocess.check_output(['git', *c], cwd=root, text=True).strip()
x = {
    'ufs_check': a.ufs_check,
    'pass_all_linked_inputs_unchanged': not (unknown or changed),
    'time_started_ns': began, 'time_finished_ns': time.time_ns(),
    'base_commit': git('rev-parse', 'HEAD'), 'worktree_clean': git('status', '--porcelain') == '',
    'commands': commands, 'toolchain': subprocess.check_output(['rustc', '-vV'], text=True),
    'graphs': graphs, 'metadata': [before[f] for f in sorted(metadata)], 'inputs': input_before,
    'artifacts': artifacts, 'unknown_source_inputs': unknown, 'changed_source_inputs': changed,
    'board': board, 'config': (out / 'input.conf').read_text(),
    'unix_packages': json.loads((unix / 'build-manifest.json').read_text())['packages'] if unix else None,
    'scope': 'UFS power and Apps SMMU domain (UFS unused); USB power profile 7 (S7A/L1/L12/BOB/L24 and SN11 votes, '
             'GPLL0 vote, USB30_PRIM GDSC, controller reset pulse, master 200 MHz and mock UTMI 19.2 MHz, five '
             'controller branches, ahb2phy branch, QUSB2 PHY reset pulse); private Apps SMMU bank for stream 0x740; '
             'non-cacheable DMA memory; dwc3-qcom UTMI select and VBUS override; DWC3 attach; the handed tree\'s '
             'QUSB2 init sequence and PLL check; Run/Stop; CDC-ACM 1209:0002 serving the kernel log once DTR is '
             'set; off the bus at usb-until-ms; reboot. No charger, Type-C or VBUS sensing.'
             + (' The device is a composite of the console and CDC-ECM (1209:0003); unix-netd has the ECM link at '
                '169.254.64.2/16 and Dropbear listens on port 22 of every address.' if a.network else '')
             + (f' USB session of {a.session_ms} ms: dwc3d steps every 500 ms; the kernel pets the probe watchdog only '
                'while DSTS shows the core running, the link on and the SOF number moving, within the span; tcp6-relay '
                'joins [::]:22 to 127.0.0.1:22; the console runs until 11 s after the span, then init reboots.'
                if a.session_ms is not None else '')
             + (' Beside it: unixd and a root archive (static BusyBox 1.37.0, Dropbear 2026.94, keys made for this '
                'image), unix-netd, Dropbear on port 22, five dbclient tries to 127.0.0.1 '
                'with uname -m and id -u.' if unix else '')
             + (' Once the console is up (or 4 s after Run/Stop), a dwc3d thread starts the ADSP: profile 6 power, '
                'PAS1 InitImage/MemSetup, the 13 pinned segments, AuthAndReset, the SMP2P ready bit, one APR '
                'GET_STATE; the DSP keeps running until the reboot. A failure keeps its handles until reset.'
                if adsp else '')
             + (' Then, under the ADSP lease, the speaker bus (GENI4 votes, I2C pads, GPIO69 high 1 ms then low 1 ms, '
                'GENI FIFO controller) and one read of the TFA9894 REVISIONNUMBER (0x03 at 0x34); GPIO69 then held '
                'high, the amplifier in reset and never written.' if a.ufs_check == 'amp-probe' else '')
             + (' Then the kernel\'s fixed speaker test tone (ADSP_SPEAKER_TONE) on the board\'s admitted amplifier, '
                'which is turned off and held in reset afterwards on every path.' if a.ufs_check == 'tone' else '')
             + (' Once the console is up (or 4 s after Run/Stop), dwc3d\'s console loop takes three samples a second apart '
                'of the PMI8998 REVID, fuel gauge (BATT_SOC, BATT_INFO) and SMB2 charger (CHGR, USBIN, MISC) '
                'registers listed in driver/pmi8998-battery READS: SPMI reads only, through the kernel\'s '
                'qcom-pmic-revid/charger/fg read grants; no PMIC write, no gauge SRAM access.'
                if a.ufs_check == 'battery' else '')
             + (f' Once the console is up, dwc3d writes LUN 0\'s GPT once (ufsd::probe::gpt_update): it reads both '
                f'copies and, only if they are sound, agree and show userdata at {a.gpt_userdata} ending the usable '
                f'range of a {a.gpt_lun_blocks}-block LUN, shortens userdata by {a.gpt_take} blocks at its end and adds '
                'a dross entry (type 4bf2d2b4-c6be-49c9-b187-59f5782decfa, the unique GUID in this config, no '
                'attributes) over exactly those blocks. It writes the backup entries and header, SYNCHRONIZE CACHE, '
                'then the primary entries and header, SYNCHRONIZE CACHE, each WRITE(10) checked against the sealed '
                'block and bytes; it reads every block back and both copies again. A table already edited is left '
                'alone. Userdata\'s file system is not touched and no longer fits: Android needs its data formatted '
                'before it can boot normally.' if a.ufs_check == 'gpt-dross' else ''),
}
record.parent.mkdir(parents=True, exist_ok=True)
record.write_text(json.dumps(x, indent=1) + '\n')
print(json.dumps({'record': str(record), 'pass': x['pass_all_linked_inputs_unchanged'],
                  'graphs': {k: len(v) for k, v in graphs.items()}, 'unknown': len(unknown), 'changed': len(changed),
                  'board': board, 'image': artifacts[f'dross-{board}.img']}, indent=1))
if unknown or changed:
    raise SystemExit('Linked source proof refused; do not boot this image')
