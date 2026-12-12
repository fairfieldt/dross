#!/usr/bin/env python3
"""Makes a root filesystem image for dross: ext4 in the profile fsd can write, owned by root, holding the given trees and
tar files in order (later ones replace earlier ones), and the directories the kernel provides things at. It works on regular
files only, and writes through debugfs, so names keep their case on a Mac and files of any size are kept.

  usage: linux/mkroot.py IMAGE MIB SOURCE...      SOURCE: a directory, or a tar file
         e.g. linux/mkroot.py target/root.img 2048 target/linux/rootfs.tar

To put it on a disk, from Linux, with the partition unmounted: `dd if=IMAGE of=PARTITION bs=1M conv=fsync` then
`resize2fs PARTITION`. That erases what is there."""
import os, stat, subprocess, sys, tarfile, tempfile
from pathlib import Path
sbin = Path(os.environ.get('E2FSPROGS', '/opt/homebrew/opt/e2fsprogs/sbin' if Path('/opt/homebrew/opt/e2fsprogs/sbin').is_dir() else '/usr/sbin'))
if not sbin.exists():
    sbin = Path('/usr/sbin')
KERNEL_DIRS = ['dev', 'proc', 'sys', 'tmp', 'run']


def quote(path):
    if '"' in path or '\n' in path:
        raise SystemExit(f'a name debugfs cannot take: {path!r}')
    return '"/' + path.lstrip('/') + '"'


class Root:
    def __init__(self, image, scratch):
        self.image, self.scratch = image, scratch
        self.dirs = {''}
        self.commands = []
        self.count = 0
        self.links = {}

    def run(self):
        script = self.scratch / 'debugfs.cmd'
        script.write_text('\n'.join(self.commands) + '\n')
        r = subprocess.run([sbin / 'debugfs', '-w', '-f', str(script), str(self.image)], capture_output=True, text=True)
        # `rm` before each file is for one an earlier source put there: usually there is none.
        problems = [l for l in r.stdout.splitlines() + r.stderr.splitlines() if not l.startswith(('debugfs', 'rm: File not found')) and any(w in l for w in ('error', 'Error', 'could not', 'Could not', 'not found', 'No space', 'File not'))]
        if r.returncode or problems:
            raise SystemExit(f'debugfs: {problems[:5]}')
        self.commands = []

    def attrs(self, path, mode):
        q = quote(path)
        self.commands += [f'sif {q} mode 0{mode:o}', f'sif {q} uid 0', f'sif {q} gid 0']

    def mkdir(self, path, mode=0o755):
        path = path.strip('/')
        if path in self.dirs:
            return
        self.mkdir(os.path.dirname(path))
        self.commands.append(f'mkdir {quote(path)}')
        self.attrs(path, stat.S_IFDIR | mode)
        self.dirs.add(path)

    def remove(self, path):
        self.commands.append(f'rm {quote(path)}')

    def file(self, path, source, mode):
        path = path.strip('/')
        self.mkdir(os.path.dirname(path))
        self.commands.append(f'rm {quote(path)}')
        self.commands.append(f'write "{source}" {quote(path)}')
        self.attrs(path, stat.S_IFREG | mode)
        self.count += 1

    def symlink(self, path, target):
        path = path.strip('/')
        self.mkdir(os.path.dirname(path))
        self.commands.append(f'rm {quote(path)}')
        self.commands.append(f'symlink {quote(path)} "{target}"')
        self.count += 1

    def hardlink(self, path, target):
        path = path.strip('/')
        self.mkdir(os.path.dirname(path))
        self.commands.append(f'rm {quote(path)}')
        self.commands.append(f'link {quote(target)} {quote(path)}')
        # debugfs's link leaves the inode's count alone, and e2fsck rejects that.
        target = target.strip('/')
        self.links[target] = self.links.get(target, 1) + 1
        self.commands.append(f'sif {quote(target)} links_count {self.links[target]}')
        self.count += 1

    def add_tree(self, tree):
        for base, dirs, files in os.walk(tree):
            relative = os.path.relpath(base, tree)
            relative = '' if relative == '.' else relative
            if relative:
                self.mkdir(relative, stat.S_IMODE(os.stat(base).st_mode))
            for name in sorted(files + [d for d in dirs if os.path.islink(os.path.join(base, d))]):
                source = os.path.join(base, name)
                target = os.path.join(relative, name)
                if os.path.islink(source):
                    self.symlink(target, os.readlink(source))
                elif os.path.isfile(source):
                    self.file(target, source, stat.S_IMODE(os.stat(source).st_mode))
            self.run()

    def add_tar(self, source):
        # Staging names come from our counter, never archive paths. Keep them distinct until debugfs has consumed
        # the batch: opening/closing the image for every member forces thousands of host journal commits.
        staged = []
        staged_bytes = 0
        def flush():
            nonlocal staged_bytes
            self.run()
            for path in staged:
                path.unlink()
            staged.clear()
            staged_bytes = 0
        with tarfile.open(source) as tar:
            for member in tar:
                name = os.path.normpath(member.name).lstrip('/')
                if name == '.' or name.startswith('..'):
                    continue
                if member.isdir():
                    self.mkdir(name, member.mode & 0o7777)
                elif member.issym():
                    self.symlink(name, member.linkname)
                elif member.islnk():
                    self.hardlink(name, os.path.normpath(member.linkname).lstrip('/'))
                elif member.isfile():
                    temporary = self.scratch / f'member-{self.count}'
                    with open(temporary, 'wb') as out, tar.extractfile(member) as data:
                        while chunk := data.read(1 << 20):
                            out.write(chunk)
                    self.file(name, temporary, member.mode & 0o7777)
                    staged.append(temporary)
                    staged_bytes += member.size
                    # Bound temporary space to this batch plus one large member.
                    if len(staged) >= 512 or staged_bytes >= 64 << 20:
                        flush()
            flush()


def main():
    if len(sys.argv) < 4:
        raise SystemExit(__doc__)
    image, mib, sources = Path(sys.argv[1]), int(sys.argv[2]), sys.argv[3:]
    if image.exists() and not image.is_file():
        raise SystemExit(f'{image}: not a regular file; this never writes to a device')
    image.parent.mkdir(parents=True, exist_ok=True)
    image.unlink(missing_ok=True)
    subprocess.run([sbin / 'mkfs.ext4', '-q', '-F', '-b', '4096', '-O', '^orphan_file,^metadata_csum_seed', '-E', 'lazy_itable_init=0,lazy_journal_init=0,root_owner=0:0', '-L', 'oscar-root', str(image), f'{mib}M'], check=True)
    with tempfile.TemporaryDirectory() as scratch:
        root = Root(image, Path(scratch))
        for d in KERNEL_DIRS + ['root', 'disk']:
            root.mkdir(d, 0o1777 if d == 'tmp' else 0o755)
        root.run()
        for source in sources:
            if os.path.isdir(source):
                root.add_tree(source)
            else:
                root.add_tar(source)
    r = subprocess.run([sbin / 'e2fsck', '-fn', str(image)], capture_output=True, text=True)
    if r.returncode:
        raise SystemExit(f'e2fsck:\n{r.stdout}')
    print(f'{image}: {root.count} files;', r.stdout.strip().splitlines()[-1].split(': ', 1)[-1])


if __name__ == '__main__':
    main()
