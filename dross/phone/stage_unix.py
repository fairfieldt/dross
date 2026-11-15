#!/usr/bin/env python3
"""Stage the phone's Unix boot root archive: BusyBox and Dropbear, and root's authorized key. The rest of its Linux
root is on its disk (desktop_graph.linux_root, at /disk/linux).

Inputs come from `unix/build.py --arch aarch64` (the pinned BusyBox and Dropbear, both static). The image holds no
secret. The phone makes its own host key on its first SSH connection and keeps it on its disk, where the root's
/etc/dropbear leads (desktop_graph.ssh_hostkey). Root logs in with the key the Mac keeps for that phone in
~/.config/dross/oneplus-6{,t}/ (phone/shell_image.py --authorized-key): only its public half is in the image.
Dropbear listens on port 22 of every address the phone has. /usr/bin/kmsg prints the kernel log, so a host can read it
over SSH (ship.py --restart waits there for init to start a shipped service). Prints the archive it wrote.

A loopback SSH check image (`check_keys`: user/dwc3d/tools/capture-console-image.py, phone/qemu_tcp6_relay.py)
also gets a throwaway host and client key, made fresh in --out, and the scripts that run Dropbear and `dbclient`
to 127.0.0.1.
"""
import argparse
import io
import os
import subprocess
import sys
import tarfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / 'unix'))
from architecture import ARCHITECTURES  # noqa: E402
sys.path.insert(0, str(HERE.parent / 'desktop/tools'))
import desktop_graph  # noqa: E402

SSHD = '''mkdir -p /etc/dropbear
/usr/sbin/dropbearconvert openssh dropbear /etc/phone-hostkey /etc/dropbear/hostkey >/dev/null 2>&1
echo "unix: sshd on port 22"
exec /usr/sbin/dropbear -F -r /etc/dropbear/hostkey -p 22
'''
# The directories a new disk lacks: programs (`/oscar`, through the link in the root) and people's files.
DISK = '''mkdir -p /disk/oscar/bin /disk/home && echo "unix: disk ready at /disk"
'''
# A bounded check: five tries a second apart, then a named failure. Its last line is the stage's result.
CHECK = '''echo "unix: shell up on $(uname -sm)"
/usr/sbin/dropbearconvert openssh dropbear /etc/phone-client /tmp/client >/dev/null 2>&1 || { echo "unix: FAIL client key"; exit 1; }
i=0
while :; do
  if out=$(/usr/sbin/dbclient -y -y -i /tmp/client -p 22 root@127.0.0.1 'uname -m; id -u' 2>/tmp/dbclient.err); then break; fi
  i=$((i+1))
  if [ $i -ge 5 ]; then echo "unix: FAIL loopback ssh after $i tries: $(cat /tmp/dbclient.err)"; exit 1; fi
  sleep 1
done
set -- $out
if [ "$1" != aarch64 ] || [ "$2" != 0 ]; then echo "unix: FAIL loopback ssh said: $out"; exit 1; fi
echo "usb: unix ok, loopback ssh ok ($1, uid $2, try $((i+1)))"
'''


def keys(out):
    """Fresh ed25519 host and client keys, OpenSSH format, for one check image only."""
    for name in ['phone-hostkey', 'phone-client']:
        key = out / name
        if not key.exists():
            subprocess.run(['ssh-keygen', '-q', '-t', 'ed25519', '-N', '', '-C', 'dross-phone-' + name, '-f', str(key)],
                           check=True)
    return out / 'phone-hostkey', out / 'phone-client'


def stage(unix, out, authorized_key=None, check_keys=False):
    """`authorized_key`: the public key root logs in with, or None for no SSH login. `check_keys`: a loopback SSH
    check image's throwaway keys and scripts."""
    arch = ARCHITECTURES['aarch64']
    busybox = unix / 'src/busybox-1.37.0'
    dropbear = unix / 'src/dropbear-2026.94'
    kmsg = out / 'kmsg'
    subprocess.run([str(HERE.parent / 'unix/cc'), '-O2', '-static', str(HERE.parent / 'unix/probe/kmsg.c'), '-o', str(kmsg)],
                   env=dict(os.environ, DROSS_LINUX_ARCH='aarch64'), check=True)
    # init's control for a root shell (unix/probe/initctl.c): ship.py --restart and `initctl restart NAME` need it.
    initctl = out / 'initctl'
    subprocess.run([str(HERE.parent / 'unix/cc'), '-O2', '-static', str(HERE.parent / 'unix/probe/initctl.c'), '-o', str(initctl)],
                   env=dict(os.environ, DROSS_LINUX_ARCH='aarch64'), check=True)
    # ufsd's GPT survey of every UFS logical unit, for a root shell (unix/probe/ufs-survey.c).
    survey = out / 'ufs-survey'
    subprocess.run([str(HERE.parent / 'unix/cc'), '-O2', '-static', str(HERE.parent / 'unix/probe/ufs-survey.c'), '-o', str(survey)],
                   env=dict(os.environ, DROSS_LINUX_ARCH='aarch64'), check=True)
    archive_path = out / 'rootfs.tar'
    with tarfile.open(archive_path, 'w', format=tarfile.USTAR_FORMAT) as archive:
        def data(name, content, mode=0o644, elf=False):
            if elf:
                arch.check_elf(content, name)
            info = tarfile.TarInfo(name)
            info.size = len(content)
            info.mode = mode
            archive.addfile(info, io.BytesIO(content))
        data('bin/busybox', (busybox / 'busybox_unstripped').read_bytes(), 0o755, elf=True)
        for binary in ['dropbear', 'dropbearkey', 'dropbearconvert', 'dbclient']:
            data('usr/sbin/' + binary, (dropbear / binary).read_bytes(), 0o755, elf=True)
        data('usr/bin/kmsg', kmsg.read_bytes(), 0o755, elf=True)
        data('usr/bin/ufs-survey', survey.read_bytes(), 0o755, elf=True)
        data('usr/bin/initctl', initctl.read_bytes(), 0o755, elf=True)
        if check_keys:
            host, client = keys(out)
            data('etc/phone-hostkey', host.read_bytes(), 0o600)
            data('etc/phone-client', client.read_bytes(), 0o600)
            data('root/.ssh/authorized_keys', (out / 'phone-client.pub').read_bytes(), 0o600)
            data('etc/phone-sshd.sh', SSHD.encode())
            data('etc/phone-ssh-check.sh', CHECK.encode())
        else:
            if authorized_key is not None:
                data('root/.ssh/authorized_keys', Path(authorized_key).read_bytes(), 0o600)
            # The phone's own host key: Dropbear's -R makes it in /etc/dropbear, which is a folder on its disk.
            kind, folder = desktop_graph.ssh_hostkey('phone')
            if kind != 'device':
                raise ValueError(f'the phone\'s host key is {kind}, not its own')
            info = tarfile.TarInfo('etc/dropbear')
            info.type, info.linkname, info.mode = tarfile.SYMTYPE, folder, 0o777
            archive.addfile(info)
        data('usr/share/licenses/busybox/LICENSE', (busybox / 'LICENSE').read_bytes())
        data('usr/share/licenses/dropbear/LICENSE', (dropbear / 'LICENSE').read_bytes())
        for path in (busybox / 'busybox.links').read_text().splitlines():
            info = tarfile.TarInfo(path.lstrip('/'))
            info.type = tarfile.SYMTYPE
            info.linkname = '/bin/busybox'
            info.mode = 0o777
            archive.addfile(info)
        # The disk is mounted at /disk when the image has one. /oscar is the same path as on a desktop's root disk,
        # where tools/ship.py puts programs and the launcher's `programs` service reads them.
        for name, target in [('oscar', '/disk/oscar')]:
            info = tarfile.TarInfo(name)
            info.type = tarfile.SYMTYPE
            info.linkname = target
            info.mode = 0o777
            archive.addfile(info)
        data('etc/phone-disk.sh', DISK.encode())
        # The one desktop graph's root: what this machine is, for tools/ship.py; the shell's `open`; logd, which keeps
        # the kernel log on the disk.
        data('etc/dross-platform', desktop_graph.record('phone'))
        # The Linux root on the disk (desktop_graph.LINUX_ROOT_DIR), which ship.py --missing puts there: init links
        # it in after the disk wait, wherever this root has nothing, and copies the apps' data it has into the user's
        # files. Without one, this root is the whole of it.
        for name in ['linux-root.sh', 'user-data.sh']:
            data('etc/' + name, (HERE.parent / 'desktop/oscar' / name).read_bytes())
        open_script = HERE.parent / 'desktop/oscar/open.sh'
        info = tarfile.TarInfo('usr/bin/open')
        info.size, info.mode = open_script.stat().st_size, 0o755
        archive.addfile(info, io.BytesIO(open_script.read_bytes()))
        for name, path in desktop_graph.unix_tools('aarch64', out).items():
            info = tarfile.TarInfo(name)
            info.size, info.mode = path.stat().st_size, 0o755
            archive.addfile(info, io.BytesIO(path.read_bytes()))
        data('etc/passwd', b'root:x:0:0:root:/root:/bin/sh\n')
        data('etc/group', b'root:x:0:\n')
        data('etc/shells', b'/bin/sh\n/bin/ash\n')
        data('etc/os-release', b'NAME=Oscar\nID=oscar\n')
    return archive_path


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('--unix', type=Path, required=True, help='unix/target/aarch64 of this checkout')
    p.add_argument('--out', type=Path, required=True)
    p.add_argument('--authorized-key', type=Path, help='the public key root logs in with')
    p.add_argument('--check-keys', action='store_true', help="a loopback SSH check image's throwaway keys and scripts")
    a = p.parse_args()
    a.out.mkdir(parents=True, exist_ok=True)
    print(stage(a.unix.resolve(), a.out.resolve(), a.authorized_key, a.check_keys))


if __name__ == '__main__':
    main()
