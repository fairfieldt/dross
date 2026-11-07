#!/usr/bin/env python3
"""Checks fsd's capabilities from a native program, across a reboot, then the disk from outside: e2fsck, and the
contents through debugfs. A disposable image, a boot of user/filetest to write and one to verify."""
import hashlib, os, subprocess, sys, tempfile
from pathlib import Path

dross = Path(__file__).resolve().parents[2]
out = dross / 'target/native-files'
sbin = Path('/opt/homebrew/opt/e2fsprogs/sbin' if Path('/opt/homebrew/opt/e2fsprogs/sbin').is_dir() else '/usr/sbin')
CONF = '''channel disk
channel files
native usbd @disk=block
native fsd @disk=block @files=files %writable=1 %files-root=/docs %epoch=$boot-epoch
native-check filetest 0 @files=files %phase=PHASE
reboot
'''


def run(*args, **kwargs):
    return subprocess.run([str(a) for a in args], check=True, **kwargs)


def debugfs(command, image, write=False):
    args = [sbin / 'debugfs'] + (['-w'] if write else []) + ['-R', command, image]
    return run(*args, capture_output=True).stdout


def main():
    out.mkdir(parents=True, exist_ok=True)
    image = out / 'disk.img'
    with tempfile.TemporaryDirectory() as tree:
        tree = Path(tree)
        (tree / 'docs/sub').mkdir(parents=True)
        (tree / 'secret.txt').write_text('secret\n')
        (tree / 'docs/hello.txt').write_text('hello\n')
        (tree / 'docs/sub/note.txt').write_text('note\n')
        run(sys.executable, dross / 'linux/mkroot.py', image, 64, tree, stdout=subprocess.DEVNULL)
    for link, target in [('/docs/link', '/secret.txt'), ('/docs/inside', 'hello.txt'), ('/docs/up', '/'), ('/docs/sub/back', '..')]:
        debugfs(f'symlink {link} {target}', image, write=True)
    secret_before = debugfs('cat /secret.txt', image)
    run('cargo', 'build', '-p', 'filetest', '--target', 'x86_64-unknown-none', '--release', cwd=dross)
    environment = {**os.environ, 'PROFILE': 'release', 'SMP': os.getenv('SMP', '4'), 'MEM': '4G', 'TIMEOUT': os.getenv('TIMEOUT', '400')}
    for phase in ['write', 'verify']:
        conf = out / f'{phase}.conf'
        conf.write_text(CONF.replace('PHASE', phase))
        log = out / f'{phase}.log'
        # build.sh copies target/linux into the ESP, which this test doesn't need beyond init's own programs.
        result = subprocess.run(['./run-qemu.sh', '-drive', f'if=none,id=stick,format=raw,file={image}', '-device', 'usb-storage,bus=xhci.0,drive=stick'],
                                cwd=dross, env={**environment, 'INIT_CONF': str(conf), 'FILETEST': '1'}, stdout=log.open('w'), stderr=subprocess.STDOUT)
        lines = [line for line in log.read_text(errors='replace').splitlines() if 'filetest:' in line and ('FAIL' in line or 'failed' in line) or 'init: ' in line and 'check' in line]
        print('\n'.join(line[:150] for line in lines[-12:]))
        if result.returncode != 0 or f'filetest: 0 failed' not in log.read_text(errors='replace'):
            raise SystemExit(f'{phase} failed; see {log}')
    fsck = subprocess.run([sbin / 'e2fsck', '-fn', image], capture_output=True, text=True)
    if fsck.returncode != 0:
        raise SystemExit(f'e2fsck: {fsck.stdout}')
    if debugfs('cat /docs/made/second.txt', image) != b'repl':
        raise SystemExit('the disk has the wrong contents')
    if b'Mode:  0755' not in debugfs('stat /docs/made/script', image):
        raise SystemExit('the script lost its permissions on the disk')
    large = debugfs('cat /docs/large.bin', image)
    expected = bytes((at ^ (at >> 8) ^ (at >> 16)) & 255 for at in range(3 << 20))
    if hashlib.sha256(large).digest() != hashlib.sha256(expected).digest():
        raise SystemExit('the large file differs on the disk')
    if debugfs('cat /secret.txt', image) != secret_before or b'stolen' in debugfs('ls -l /', image):
        raise SystemExit('something outside /docs changed')
    print('native files: ok')


if __name__ == '__main__':
    main()
