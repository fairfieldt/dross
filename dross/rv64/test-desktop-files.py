#!/usr/bin/env python3
"""Whether the RV64 desktop keeps files: on QEMU virt, with an NVMe disk, on an x86_64 machine, never TCG on the Mac. Installs the filesystem as
the board does, then boots the desktop twice with Notepad and Scrawl typed at through the seat, and checks the disk from outside. Also that it
comes up with no drive, and leaves another disk alone. Needs unix/build.py --arch riscv64 first. usage: test-desktop-files.py OUT"""
import hashlib, os, subprocess, sys, time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import cohort
from pack import pack

ROOT = cohort.ROOT
QEMU = os.environ.get('QEMU_RV64', '/storage/work/dross-aarch64/bin/qemu-system-riscv64')
SBIN = Path('/usr/sbin')
NATIVE = ROOT / 'desktop/target/riscv64gc-unknown-none-elf/release'
out = Path(sys.argv[1]).resolve()
out.mkdir(parents=True, exist_ok=True)


def run(*args, **kwargs):
    return subprocess.run([str(a) for a in args], check=True, cwd=ROOT, **kwargs)


def build():
    tools = ROOT / 'desktop/tools'
    native = dict(os.environ, CC_riscv64gc_unknown_none_elf=str(tools / 'cc-native-rv64'), AR_riscv64gc_unknown_none_elf=str(tools / 'ar-native'))
    for package in ['oscar-notepad', 'oscar-scrawl']:
        run('cargo', 'build', '--manifest-path', 'desktop/Cargo.toml', '--release', '--target', 'riscv64gc-unknown-none-elf',
            '--config', 'profile.release.debug=0', '-p', package, '--features', 'app', '--bins', env=native)
    run(sys.executable, 'rv64/make-desktop-fs.py', out / 'fixture.ext4', '32')
    run('sh', 'rv64/build.sh', 'rv-nvme', env=dict(os.environ, DROSS_RV_NVME_MODE='install', DROSS_RV_NVME_FIXTURE=str(out / 'fixture.ext4')))
    (out / 'install.Image').write_bytes((ROOT / 'target/dross-rv64-rv-nvme-install.Image').read_bytes())
    # The Radeon core's C needs clang: on a machine without it, build rv-desktop elsewhere and copy its Image and module to target/.
    if not os.environ.get('RV_DESKTOP_BUILT'):
        run('sh', 'rv64/build.sh', 'rv-desktop', env=native)
    (out / 'desktop.Image').write_bytes((ROOT / 'target/dross-rv64-rv-desktop.Image').read_bytes())
    marker = out / 'files-check'
    marker.write_text('Type at Notepad and Scrawl.\n')
    modules, _ = cohort.desktop()
    modules = dict(modules, **{'oscar-notepad': NATIVE / 'oscar-notepad', 'oscar-scrawl': NATIVE / 'oscar-scrawl', 'files-check': marker})
    pack(out / 'bundle', list(modules.items()))
    # What run-unmatched.py boots: it gives the board its entropy another way.
    pack(out / 'board-bundle', list(modules.items()), include_entropy=False)


def boot(name, kernel, disk, done, fail, limit=900, bundle=True, cache='writeback'):
    command = [QEMU, '-machine', 'virt', '-cpu', 'sifive-u54', '-smp', '4', '-m', '8G', '-kernel', str(kernel),
               '-nographic', '-monitor', 'none', '-no-reboot', '-nic', 'none']
    if bundle:
        command += ['-initrd', str(out / 'bundle')]
    if disk:
        command += ['-drive', f'if=none,id=nvm,format=raw,file={disk},cache={cache}', '-device', 'nvme,serial=DROSS0001,drive=nvm']
    log = out / f'{name}.log'
    started = time.monotonic()
    with log.open('wb') as output:
        process = subprocess.Popen(command, stdin=subprocess.DEVNULL, stdout=output, stderr=subprocess.STDOUT)
        result = 'timed out'
        while time.monotonic() - started < limit:
            time.sleep(2)
            text = log.read_text(errors='replace')
            if fail in text or 'panic on cpu' in text or 'init: panic' in text:
                result = 'failed'
                break
            if done in text:
                result = 'done'
                break
            if process.poll() is not None:
                result = f'exited {process.returncode}'
                break
        time.sleep(2)
        process.kill()
        process.wait()
    print(f'{name}: {result} in {time.monotonic() - started:.0f} s', flush=True)
    return log.read_text(errors='replace'), result == 'done'


def debugfs(image, command):
    return subprocess.run([SBIN / 'debugfs', '-R', command, image], capture_output=True).stdout


def fsck(image):
    result = subprocess.run([SBIN / 'e2fsck', '-fn', image], capture_output=True, text=True)
    print('e2fsck', result.returncode, result.stdout.strip().splitlines()[-1][:90], flush=True)
    return result.returncode == 0


def main():
    if '--no-build' not in sys.argv:
        build()
    passed = True
    disk = out / 'disk.img'
    with disk.open('wb') as file:
        file.truncate(40 << 30)
    _, ok = boot('install', out / 'install.Image', disk, 'rv-nvme: install: programs exited well', 'FAIL', bundle=False, cache='unsafe')
    # Writing 32 GiB leaves the host with more to sync than one request's deadline allows on a busy disk.
    if not (ok and fsck(disk)):
        sys.exit('FAIL: install')
    done = 'compositor, terminal and surface reclamation PASS'
    for name in ['desktop-first', 'desktop-second']:
        text, ok = boot(name, out / 'desktop.Image', disk, done, 'files-check notepad FAIL')
        for line in text.splitlines():
            if 'files-check' in line or 'files on NVMe' in line or 'files stopped' in line or 'stopped clean' in line:
                print('  ', line[:150])
        passed &= ok and 'files-check notepad PASS' in text and 'files-check scrawl PASS' in text and fsck(disk)
    for name in ['note.txt', 'copy-note.txt', 'scrawl.md', 'copy-scrawl.md']:
        print(name, debugfs(disk, f'cat /home/{name}')[:60])
    passed &= debugfs(disk, 'cat /home/note.txt') == debugfs(disk, 'cat /home/copy-note.txt') != b''
    # No drive: the desktop still comes up, with no files.
    text, ok = boot('no-drive', out / 'desktop.Image', None, done, 'never', limit=300)
    told = text.find('launcher: files:')
    print('no drive: launcher answered within 20 s:', -1 < told < text.find('notepad asked 20 s ago'), flush=True)
    passed &= ok and 'no NVMe drive, so no files' in text and -1 < told < text.find('notepad asked 20 s ago')
    # Another filesystem: refused, and untouched.
    other = out / 'other.img'
    other.unlink(missing_ok=True)
    subprocess.run([SBIN / 'mke2fs', '-q', '-F', '-t', 'ext4', '-b', '4096', other, '256M'], check=True)
    before = hashlib.sha256(other.read_bytes()).hexdigest()
    text, ok = boot('other-disk', out / 'desktop.Image', other, done, 'never', limit=300)
    same = hashlib.sha256(other.read_bytes()).hexdigest() == before
    print('other disk unchanged:', same, flush=True)
    passed &= ok and same and 'UUID mismatch' in text
    disk.unlink(); other.unlink()
    print('PASS' if passed else 'FAIL', flush=True)
    sys.exit(0 if passed else 1)


main()
