#!/usr/bin/env python3
"""End-of-session power path in AArch64 HVF guests: unmodified init and powerd, a model SMC and a stand-in
launcher (fixtures/session_power_native.rs). Each case must show the SMC sequence, init's acknowledged
platform request and then init's kernel exit."""
import argparse
import os
from pathlib import Path
import selectors
import subprocess
import sys
import time

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / 'rv64'))
from module import compact
from pack import pack

CASES = {'menu-restart': 'Restart', 'menu-off': 'PowerOff', 'phone-restart': 'Restart', 'phone-off': 'PowerOff', 'button': 'PowerOff', 'lid': 'PowerOff',
         'lid-button': 'Restart', 'unix-poweroff': 'PowerOff', 'unix-reboot': 'Restart', 'stuck-end': 'Restart',
         'unix-reboot-disk': 'Restart', 'button-dialog-off': 'PowerOff', 'button-dialog-restart': 'Restart',
         'button-dialog-cancel': 'Restart', 'button-silent': 'PowerOff'}
# Lines a case's log must also have, in this order.
MARKERS = {
    'button': ['powerd: power button ends the session'],
    'button-dialog-off': ['powerd: power button; the launcher is asked', 'powerd: the power dialog is showing', 'powerd: PowerOff requested'],
    'button-dialog-restart': ['powerd: power button; the launcher is asked', 'powerd: the power dialog is showing', 'powerd: Restart requested'],
    'button-dialog-cancel': ['powerd: the power dialog is showing', 'powerd: the power dialog is cancelled',
                             'launcher still running after Cancel', 'powerd: Restart requested'],
    'button-silent': ['powerd: power button; the launcher is asked', "powerd: the launcher didn't show the power dialog within",
                      'powerd: power button ends the session'],
}
E2FSPROGS = Path(os.environ.get('E2FSPROGS', '/opt/homebrew/opt/e2fsprogs/sbin'))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--work', type=Path, default=ROOT / 'target/session-power')
    parser.add_argument('--log', type=Path, help='directory for guest logs (default: WORK/logs)')
    parser.add_argument('cases', nargs='*', choices=[[]] + list(CASES), help='cases to run (default: all)')
    args = parser.parse_args()
    work = args.work.resolve()
    logs = (args.log or work / 'logs').resolve()
    logs.mkdir(parents=True, exist_ok=True)
    target = work / 'cargo'
    common = ['--locked', '--offline', '--target-dir', str(target), '--release', '--config', 'profile.release.debug=0']

    def run(*command, env=None):
        subprocess.run(command, cwd=ROOT, check=True, env={**os.environ, **(env or {})})

    run('cargo', 'build', *common, '--target', 'aarch64-unknown-none', '-p', 'init', '-p', 'powerd', '-p', 'dross-unixd',
        '-p', 'fsd', '--bin', 'init', '--bin', 'powerd', '--bin', 'unixd', '--bin', 'fsd')
    run('cargo', 'build', *common, '--target', 'aarch64-unknown-none', '-p', 'virtiod', '--features', 'native', '--bin', 'virtiod')
    # The Unix root with BusyBox, as unix/build.py stages it.
    rootfs = ROOT / 'unix/target/aarch64/esp/modules/rootfs.tar'
    if not rootfs.is_file() and any(case.startswith('unix-') for case in (args.cases or CASES)):
        run('python3', 'unix/build.py', '--arch', 'aarch64')
    crate = work / 'fixture'
    (crate / 'src').mkdir(parents=True, exist_ok=True)
    (crate / 'src/main.rs').write_bytes((ROOT / 'user/powerd/fixtures/session_power_native.rs').read_bytes())
    (crate / 'Cargo.toml').write_text(f'''[package]
name = "session-power-fixture"
version = "0.1.0"
edition = "2024"
[workspace]
[dependencies]
dross-rt = {{ path = "{ROOT / 'user/rt'}" }}
dross-abi = {{ path = "{ROOT / 'abi'}" }}
powerd = {{ path = "{ROOT / 'user/powerd'}", default-features = false }}
apple-smc = {{ path = "{ROOT / 'user/apple-smc'}", default-features = false }}
[profile.release]
panic = "abort"
''')
    (crate / 'build.rs').write_text(f'fn main() {{ println!("cargo:rustc-link-arg=-T{ROOT / "user/user.ld"}"); }}\n')
    if not (crate / 'Cargo.lock').exists():
        (crate / 'Cargo.lock').write_bytes((ROOT / 'Cargo.lock').read_bytes())
    run('cargo', 'build', '--offline', '--target-dir', str(target), '--release', '--target', 'aarch64-unknown-none',
        '--manifest-path', str(crate / 'Cargo.toml'))
    inputs = work / 'inputs'
    inputs.mkdir(exist_ok=True)
    binaries = {}
    for name in ['init', 'powerd', 'unixd', 'fsd', 'virtiod', 'session-power-fixture']:
        binaries[name] = inputs / name
        binaries[name].write_bytes(compact((target / 'aarch64-unknown-none/release' / name).read_bytes()))
    run('cargo', 'build', *common, '--target', 'aarch64-unknown-none-softfloat', '-p', 'dross',
        env={'DROSS_A64_INIT': str(binaries['session-power-fixture'])})
    image = inputs / 'kernel.Image'
    run('python3', 'aarch64/image.py', str(target / 'aarch64-unknown-none-softfloat/release/dross'), str(image))
    failures = []
    for case, action in CASES.items():
        if args.cases and case not in args.cases:
            continue
        (inputs / 'case').write_text(case)
        bundle = inputs / f'{case}.bundle'
        disk = case == 'unix-reboot-disk'
        pack(bundle, [('init', binaries['session-power-fixture']), ('production-init', binaries['init']), ('powerd', binaries['powerd']),
                      ('fixture', binaries['session-power-fixture']), ('case', inputs / 'case')]
             + ([('unixd', binaries['unixd']), ('rootfs.tar', rootfs)] if case.startswith('unix-') else [])
             + ([('virtiod', binaries['virtiod']), ('fsd', binaries['fsd'])] if disk else []), include_entropy=False)
        for cpus in [1, 4]:
            command = ['qemu-system-aarch64', '-machine', 'virt,gic-version=3', '-accel', 'hvf', '-cpu', 'host',
                       '-smp', str(cpus), '-m', '1G', '-kernel', str(image), '-initrd', str(bundle), '-nographic',
                       '-monitor', 'none', '-no-reboot', '-nic', 'none']
            image_file = inputs / f'{case}-{cpus}.img'
            if disk:
                # A fresh journaled ext4 disk each run; the guest writes a file and syncs it before the session ends.
                image_file.unlink(missing_ok=True)
                tree = inputs / 'disk-tree'
                tree.mkdir(exist_ok=True)
                (tree / 'reboot.sh').write_text('echo written > /disk/written\nsync\nsleep 2\nreboot\n')
                (tree / 'logger.sh').write_text('while echo line >> /disk/logged; do sleep 0.1; done\necho logger: write failed\nexit 1\n')
                subprocess.run([str(E2FSPROGS / 'mkfs.ext4'), '-q', '-F', '-b', '4096', '-O', '^orphan_file,^metadata_csum_seed',
                                '-d', str(tree), str(image_file), '64M'], check=True)
                command += ['-global', 'virtio-mmio.force-legacy=false',
                            '-drive', f'if=none,id=disk,format=raw,file={image_file}', '-device', 'virtio-blk-device,drive=disk']
            output = bytearray()
            started = time.monotonic()
            with subprocess.Popen(command, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                                  stderr=subprocess.STDOUT) as child:
                selector = selectors.DefaultSelector()
                selector.register(child.stdout, selectors.EVENT_READ)
                while time.monotonic() - started < (90 if case in ('stuck-end', 'unix-reboot-disk') else 30) and child.poll() is None:
                    if selector.select(0.1):
                        output.extend(os.read(child.stdout.fileno(), 65536))
                if child.poll() is None:
                    child.kill()
                output.extend(child.stdout.read() or b'')
                child.wait()
            text = output.decode(errors='replace')
            (logs / f'{case}-{cpus}.log').write_text(text)
            if case.startswith('phone-'):
                # The charger owner has already stopped when init makes the selected kernel call.
                markers = [f'powerd: {action} requested', 'power: powerd stopped for the session',
                           f'power: {action} through the kernel after session drain (finished=true)']
                offsets = [text.find(marker) for marker in markers]
                passed = child.returncode == 0 and min(offsets) >= 0 and offsets == sorted(offsets)
                print(f'{case} cpus={cpus}: {"PASS" if passed else "FAIL"}', flush=True)
                if not passed:
                    failures.append(f'{case}-{cpus}')
                continue
            # init asks for its configured restart; the menu or button chooses what powerd runs.
            acknowledged = 'power: platform Restart: Ok(CommandAcknowledged)'
            wanted = [f'session-power CPU: {case} participant ', f'powerd: {action} status=CommandAcknowledged', acknowledged,
                      'system: exit requested by production-init']
            if case == 'stuck-end':
                # init never asks: powerd acts after its bound, and the model SMC doesn't stop the guest.
                wanted = [f'session-power CPU: {case} participant ', 'powerd: session deadline expired; forcing Restart with incomplete drain',
                          f'powerd: {action} status=CommandAcknowledged']
            if disk:
                # The platform restart cut the power; init's own exit never comes. What matters is the disk.
                wanted = [f'powerd: {action} status=CommandAcknowledged', 'model SMC cuts the power',
                          'power: disks finished in']
            missing = [marker for marker in wanted if marker not in text]
            at = 0
            for marker in MARKERS.get(case, []):
                found = text.find(marker, at)
                if found < 0:
                    missing.append(f'{marker} (in order)')
                else:
                    at = found
            if disk:
                header = subprocess.run([str(E2FSPROGS / 'dumpe2fs'), '-h', str(image_file)], capture_output=True, text=True).stdout
                state = next((l.split(':', 1)[1].strip() for l in header.splitlines() if l.startswith('Filesystem state:')), '?')
                features = next((l for l in header.splitlines() if l.startswith('Filesystem features:')), '')
                print(f'{case} cpus={cpus}: disk state {state!r}{", needs_recovery" if "needs_recovery" in features else ""}', flush=True)
                if state != 'clean' or 'needs_recovery' in features:
                    missing.append('disk clean with no journal to replay')
                finishing = text.find('power: finishing the disks')
                if finishing >= 0 and 'service /bin/busybox: start' in text[finishing:]:
                    missing.append('no service started again once the disks are being finished')
                debugfs = subprocess.run([str(E2FSPROGS / 'debugfs'), '-R', 'cat /written', str(image_file)],
                                         capture_output=True, text=True).stdout
                if 'written' not in debugfs:
                    missing.append('the synced file on the disk')
            sequence = next((line for line in text.splitlines() if 'SMC sequence' in line), '')
            if not sequence.endswith('PASS'):
                missing.append('sequence PASS')
            if not missing and case not in ('stuck-end', 'unix-reboot-disk') and text.find('system: exit requested') < text.find(acknowledged):
                missing.append('kernel exit after the acknowledgement')
            print(f'{case} cpus={cpus}: {"PASS" if not missing else "FAIL " + repr(missing)}', flush=True)
            if missing:
                failures.append(f'{case}-{cpus}')
    sys.exit(1 if failures else 0)


if __name__ == '__main__':
    main()
