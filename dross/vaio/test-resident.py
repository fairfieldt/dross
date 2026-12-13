#!/usr/bin/env python3
"""Proves, in QEMU, Dross at home on the VAIO's D: (vaio/xp.py `resident`; `cargo xtask install|run|stop vaio`), under
KVM on an x86_64 Linux machine (voyage; never TCG on the Mac).

  vaio/test-resident.py HOST DIR BASE    from this machine: makes the images here, copies them and the scripts to
                                         DIR on HOST, runs the proof there and brings its logs back to
                                         target/vaio-resident/out
  vaio/test-resident.py run DIR BASE     on HOST (what the line above runs there)
  vaio/test-resident.py never-ok BOOT_BIN
                                         on the VAIO itself, from the controller, Dross from D: running and no
                                         session: BOOT_BIN with an init that never reports booted OK, as a trial,
                                         then the watchdog's way back to the boot image (never_ok)

BASE is the registered `vaio` machine build on HOST (manifest.json, boot.bin with paged fonts, disk-programs.tar,
data.img, g2ldr, g2ldr.mbr and ssh-client). Its data.img and shipped toolkit-linked programs start the test.

The machine is QEMU's pc as i586/run-vm.py has it (a Pentium, 112 MB, PIIX IDE, ATI RV100, two OHCI), with an e1000 on
QEMU's user network at the cable's addresses (this side 192.168.77.1, Dross 192.168.77.2) and SSH forwarded to it from
a port on HOST. Its disk is shaped like the VAIO's: an MBR with partition 1 NTFS (C:) and an extended partition holding
the NTFS partition 5 (D:), made with mkntfs and libntfs-3g. GRUB in the MBR stands in for NTLDR and g2ldr (its core
image is g2ldr's: the same modules and the same search for /dross/grub.cfg) and reads C:\\dross\\grub.cfg, xp.py's
menu, and grubenv as `xp.py resident` leaves it (Dross from D: the default). D:\\dross holds data.img (BASE's) and
boot.img, a boot-slots FAT of xp.SLOTS_MIB with image A in its boot slot, as `xp.py resident` makes it.

The images A, B, C and D are the VAIO's graph as far as QEMU goes (resident_platform): vaio-vm's drivers with
vaio.toml's storage, boot slots, watchdog, boot-update's restart route to powerd, fixed address and after-session lines,
and unix-nic on the e1000 where the machine has its USB adapter; the kernel, toolkit-linked apps and paged fonts are BASE's. Each has its disk programs (`cargo xtask install` puts them on the
data disk beside its boot.bin): BASE's, with oscar-notepad changed in B, C and D, so the launcher's line for it says
whose copy ran. The data disk starts as BASE's data.img, its programs in /oscar/store, with a user's file added
(USER_FILE); both must be as they were after the installs. C and D never boot OK: a check that fails comes before init's booted-OK
word. D also lacks boot-update's restart route, as a trial that hangs would: only the watchdog ends it.

The flow goes through tools/platform.py's own install, run and stop (its address and ports pointed at QEMU's): A boots
from the boot slot; `install` sends B over SSH as a trial (ship_boot, boot-update); `run` restarts into it and is ready
once boot-update has confirmed it; `stop` restarts into B; `install` sends C; `run` restarts into C, which never boots
OK: boot-update asks powerd for a restart (the kernel's cycle), GRUB finds the trial tried and loads the previous
image, B, and boot-update there puts the slots back, which `run` reports; one more restart comes up on B from the boot
slot; then D the same way, but ended by the watchdog's reset; and Dross asks for XP once (platform's vaio_to_xp,
boot-slots' other_once), so GRUB's next start goes to XP's entry, whose loader isn't on this disk: its error on the
serial line is the sign (as vaio/test-once.py has it). QEMU's pc has no ALi M7101, so a watchdog stands in for
it: armed when a kernel starts with dross-boot-slot=trial, stopped when ali-watchdog logs the confirmation, and
otherwise resetting the machine xp.TRIAL_WATCHDOG_SECONDS after. A switch-off (restart=cycle's S4 or S5) is followed by
QEMU's reset, as the clock's alarm switches the machine on again.

Then the disk QEMU leaves is compared with the one it started from: only bytes inside data.img's and boot.img's
clusters on D: and grubenv's on C: may have changed, and data.img must pass e2fsck -fn. The boot slots as they end are
read here with boot-slots-host.
"""
import gzip
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import re
import shlex
import shutil
import socket
import subprocess
import sys
import tarfile
import tempfile
import threading
import time
import tomllib

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent
sys.path[:0] = [str(HERE), str(ROOT / 'i586')]
import xp  # noqa: E402

# Here, what prepare makes and the run's results; VAIO_RESIDENT_OUT gives a second run its own while one goes on.
OUT = Path(os.environ.get('VAIO_RESIDENT_OUT', ROOT / 'target/vaio-resident'))
# What the run on HOST needs of this tree.
TREE = ['vaio/test-resident.py', 'vaio/xp.py', 'i586/grub.py', 'i586/disk.py', 'tools/pinned.py', 'tools/platform.py',
        'platforms.toml', 'stability/desktop_ready.py', 'desktop/tools/ship_boot.py', 'desktop/oscar/platforms/vaio.toml',
        'user/filedisk/tools/make-fixtures.py']
IMAGES = 'ABCD'
# The machine's USB adapter, as far as QEMU goes: an e1000 on the cable's network.
NIC = 'service unix-nic @ethernet=ethernet @resource/dma-physical=resource/dma-physical'
# vaio.toml's lines for D:'s two files, the boot slots and the watchdog.
VAIO_CHANNELS = ('ata', 'bootslots', 'bootfiles', 'trialok', 'trialbooted', 'trialrestart', 'bootview', 'bootimage2', 'camera-microcode')
# boot-update's route to powerd for the restart after a trial that never boots OK (vaio.toml's powerd line).
RESTART_ROUTE = '@trialrestart=power-menu/boot-update'
VAIO_DRIVERS = ('service atad ', 'service filedisk ', 'service ali-watchdog ')
NEVER_OK = 'check /bin/busybox 0 false'
# The disk program each of B, C and D changes (a few bytes after its end, naming the image), started over SSH to see
# which image's copy the launcher runs.
MARKED, MARKED_APP = 'oscar-notepad', 'notepad'
BOOTED_WORD = 'send trialbooted ok'
# A user's file, put in BASE's data.img before the machine first starts, as the VAIO's own data disk has them.
USER_FILE, USER_TEXT = 'home/resident-proof.txt', 'the user\'s, from before any install\n'
SECTOR = 512
C_MIB, D_MIB = 64, 640
CLUSTER = 4096
NTFS, EXTENDED = 0x07, 0x0f
SERIAL = 'serial --unit=0 --speed=115200\nterminal_input serial console\nterminal_output serial console\n'
OHCI = ['0x0f', '0x14']
CABLE = '192.168.77'


def load(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def sha256(path):
    with open(path, 'rb') as source:
        return hashlib.file_digest(source, 'sha256').hexdigest()


# ---- here: the images ----

def toml(data, prefix=''):
    """DATA as TOML, for the tables desktop/oscar/platforms/*.toml have: strings, numbers, booleans, lists of those,
    and tables."""
    def value(v):
        if isinstance(v, bool):
            return 'true' if v else 'false'
        if isinstance(v, int):
            return str(v)
        if isinstance(v, str):
            return json.dumps(v)
        if isinstance(v, list):
            return '[' + ', '.join(value(x) for x in v) + ']'
        raise TypeError(f'{v!r} in a platform file')
    lines = [f'{key} = {value(v)}' for key, v in data.items() if not isinstance(v, dict)]
    for key, v in data.items():
        if isinstance(v, dict):
            lines += ['', f'[{prefix}{key}]', toml(v, f'{prefix}{key}.')]
    return '\n'.join(lines)


def resident_platform(never_ok=False, restart=True):
    """vaio-vm.toml with vaio.toml's lines for Dross at home on D:: atad's whole disk to filedisk alone, D:'s data disk
    and boot slots, ali-watchdog, fsd's files channel for boot-update, boot-update's restart route to powerd, the fixed
    address, the boot-staging folder and the after-session lines; and unix-nic's e1000 holding `ethernet` in place of
    usbd's adapter. NEVER_OK: a check that fails before init's booted-OK word. RESTART=False: no restart route, so a
    trial that never boots OK waits for the watchdog, as one that hangs would."""
    platforms = ROOT / 'desktop/oscar/platforms'
    vm = tomllib.loads((platforms / 'vaio-vm.toml').read_text())
    vaio = tomllib.loads((platforms / 'vaio.toml').read_text())

    def one(prefix):
        found = [line for line in vaio['base']['drivers'] if line.startswith(prefix)]
        assert len(found) == 1, (prefix, found)
        return found[0]
    base = vm['base']
    wanted = [c for c in VAIO_CHANNELS if restart or c != 'trialrestart']
    base['channels'] = base['channels'] + [c for c in vaio['base']['channels'] if c.split()[1] in wanted]
    assert one('service powerd ').count(RESTART_ROUTE) == 1, 'vaio.toml\'s powerd has no route for boot-update'
    drivers, replaced = [], 0
    for line in base['drivers']:
        if line.startswith('service powerd ') and restart:
            drivers.append(f'{line} {RESTART_ROUTE}')
        elif line.startswith('service atad '):
            drivers += [one(prefix) for prefix in VAIO_DRIVERS]
            replaced += 1
        elif line.startswith('service boot-image '):
            drivers.append(one('service boot-image '))
        elif line.startswith('service usbd '):
            drivers.append(line.replace(' @ethernet=ethernet', ''))
            if '%service=usbd-14' in line:
                drivers.append(NIC)
                replaced += 1
        else:
            drivers.append(line)
    assert replaced == 2, 'vaio-vm.toml has no atad line or no usbd-14 line'
    base['drivers'] = drivers
    base['fsd'] = vaio['base']['fsd']
    # The fixed address on link 1; QEMU has no bridge for link 2.
    base['netd'] = vaio['base']['netd'].replace(' @ethernet2=ethernet2 %dhcp2=1', '')
    assert 'ethernet2' not in base['netd'], base['netd']
    after = list(vaio['base']['after-session'])
    if not restart:
        after = [line.replace(' @trialrestart=restart', '') for line in after]
        assert not any('trialrestart' in line for line in after), after
    if never_ok:
        after.insert(after.index(BOOTED_WORD), NEVER_OK)
    base['after-session'] = base.get('after-session', []) + after
    vm['boot-staging'] = vaio['boot-staging']
    return vm


def init_conf(source_sha, never_ok=False, restart=True, disk_programs='', storage_only=False):
    """init.conf of resident_platform, as i586/build-graph.py makes the vaio image's."""
    sys.path[:0] = [str(ROOT / 'desktop/tools')]
    import app_catalog
    import desktop_graph
    with tempfile.TemporaryDirectory() as folder:
        for path in desktop_graph.PLATFORMS.glob('*.toml'):
            shutil.copy(path, folder)
        platform = resident_platform(never_ok, restart)
        if storage_only:
            # The DMA test has no radio or power-switch stand-in; do not start either service.
            platform['base']['drivers'] = [line for line in platform['base']['drivers']
                                           if not line.startswith(('service btd ', 'service bluetooth-switch-fake '))]
        Path(folder, 'vaio-resident.toml').write_text(toml(platform) + '\n')
        saved, desktop_graph.PLATFORMS = desktop_graph.PLATFORMS, Path(folder)
        try:
            shipped = app_catalog.platform('vaio')
            start = 'terminal' if any(entry.id == 'terminal' for entry in shipped.entries) else ''
            return desktop_graph.init_conf('vaio-resident', source_sha=source_sha, catalog='vaio', packs=True,
                                           start=start, fonts='@module/fonts.pack=fonts-pack',
                                           resources='@module/resources.pack=pack @bootimage=boot-image', tailscale=False, toolkit=True,
                                           values={'hostname': 'vaio'},
                                           launcher_extra=f'%disk-programs={disk_programs}' if disk_programs else '')
        finally:
            desktop_graph.PLATFORMS = saved


def named(conf):
    """The bundle's modules CONF names: programs of `service`, `native` and `native-check` lines, and `@module/` grants."""
    names = set()
    for line in conf.splitlines():
        words = line.split()
        if len(words) > 1 and words[0] in ('service', 'native', 'native-check') and '/' not in words[1]:
            names.add(words[1])
        names |= set(re.findall(r'@module/([A-Za-z0-9._-]+)=', line))
    return names


def run(*command, **arguments):
    return subprocess.run([str(word) for word in command], cwd=ROOT, check=True, **arguments)


def boot_parts(graph, boot_bin, folder):
    """The kernel, bundle and paged fonts in this machine build. Replacing init.conf must keep the paged files."""
    kernel, fonts = folder / 'kernel', []
    with tarfile.open(boot_bin) as archive:
        kernel.write_bytes(archive.extractfile(graph.BOOT_IMAGE[0]).read())
        bundle = archive.extractfile(graph.BOOT_IMAGE[1]).read()
        for member in archive.getmembers():
            path = Path(member.name)
            if member.isfile() and path.parent == Path('paged/fonts'):
                font = folder / path.name
                font.write_bytes(archive.extractfile(member).read())
                fonts.append(font)
    return kernel, bundle, fonts


def prepare(host, directory, base):
    """Use BASE's actual machine boot image and disk program archive, including the toolkit-linked launcher. Only the
    config, QEMU stand-in NIC, per-boot seed/time, and marked test app change."""
    sys.path[:0] = [str(ROOT / 'desktop/tools'), str(ROOT / 'rv64')]
    import app_catalog
    import pack
    graph = load('build_graph', ROOT / 'i586/build-graph.py')
    plat = load('host_platform', ROOT / 'tools/platform.py')
    OUT.mkdir(parents=True, exist_ok=True)
    fetched = OUT / 'base'
    fetched.mkdir(exist_ok=True)
    run('scp', '-q', *(f'{host}:{base}/{name}' for name in ('manifest.json', 'disk-programs.tar', 'boot.bin')), fetched)
    manifest = json.loads((fetched / 'manifest.json').read_text())
    source_sha = manifest['source_sha']
    for name in ('disk-programs.tar', 'boot.bin'):
        assert sha256(fetched / name) == manifest['files'][name]['sha256'], name
    kernel, bundle, fonts = boot_parts(graph, fetched / 'boot.bin', fetched)
    assert fonts, 'expected paged fonts in the machine boot image'
    modules = {name: data for name, data in pack.unpack(bundle).items()
               if name not in ('entropy.seed', 'boot-epoch', 'init.conf')}
    run('cargo', 'build', '--manifest-path', 'unix/Cargo.toml', '--locked', '--release',
        *app_catalog.native_target('i586'), '-p', 'unix-nic', '--bin', 'unix-nic',
        env={**os.environ, **app_catalog.native_environment('i586')})
    nic = ROOT / 'unix/target' / app_catalog.NATIVE_TARGET['i586'] / 'release/unix-nic'
    # vaio-vm's switch stands in for the SPIC; the running btd is still the machine build's.
    power_switch = graph.cargo('btd', '', 'bluetooth-switch-fake')
    run(sys.executable, 'i586/check-instructions.py', nic, power_switch, stdout=subprocess.DEVNULL)
    modules.update({path.name: graph.module(path) for path in (nic, power_switch)})
    image_id, files, listing = plat.read_disk_programs(fetched / 'disk-programs.tar')
    programs = {name: files[sha] for name, sha in (line.split() for line in listing.decode().splitlines())}
    toolkit = app_catalog.TOOLKIT
    assert programs[f'{toolkit}.{manifest["toolkit"]["id"]}'] == modules[toolkit]
    assert graph.disk_programs(programs)[0] == image_id == manifest['disk_programs_id']
    for image in IMAGES:
        own = dict(programs)
        if image != 'A':
            own[MARKED] = programs[MARKED] + f'\0test-resident {image}'.encode()
        disk_id, disk_files = graph.disk_programs(own)
        graph.write_tar(OUT / f'disk-programs-{image}.tar', disk_files)
        (OUT / f'disk-programs-{image}.id').write_text(disk_id + '\n')
        conf = init_conf(source_sha, never_ok=image in 'CD', restart=image != 'D', disk_programs=disk_id)
        (OUT / f'init-{image}.conf').write_text(conf)
        missing = named(conf) - set(modules)
        if missing:
            raise SystemExit(f'init.conf names modules the bundle lacks: {sorted(missing)}')
        entries = [*sorted({**modules, 'init.conf': conf.encode()}.items()), ('entropy.seed', os.urandom(32)),
                   ('boot-epoch', str(int(time.time())).encode())]
        bundle = OUT / f'bundle-{image}'
        bundle.write_bytes(pack.encode(entries))
        graph.boot_image(OUT / f'boot-{image}.bin', kernel, bundle, fonts)
    slots = OUT / 'boot.img'
    slots.unlink(missing_ok=True)
    run('cargo', 'build', '--locked', '-q', '-p', 'boot-slots', '--features', 'host', '--bin', 'boot-slots-host')
    blocks = str(xp.SLOTS_MIB << 8)
    for command in (['format'], ['install', OUT / 'boot-A.bin']):
        run(xp.SLOTS_HOST, slots, 0, blocks, *command, stdout=subprocess.DEVNULL)
    with open(slots, 'rb') as source, gzip.open(OUT / 'boot.img.gz', 'wb', compresslevel=1) as packed:
        shutil.copyfileobj(source, packed)
    slots.unlink()
    for image in IMAGES:
        print(f'boot-{image}.bin: {(OUT / f"boot-{image}.bin").stat().st_size} bytes, sha256 '
              f'{sha256(OUT / f"boot-{image}.bin")}')


def remote(host, directory, base):
    prepare(host, directory, base)
    run('ssh', '-o', 'BatchMode=yes', host, f'mkdir -p {shlex.quote(directory)}/tree')
    with subprocess.Popen(['ssh', '-o', 'BatchMode=yes', host, f'tar -C {shlex.quote(directory)}/tree -xf -'],
                          stdin=subprocess.PIPE) as unpack:
        with tarfile.open(fileobj=unpack.stdin, mode='w|') as archive:
            for path in TREE:
                archive.add(ROOT / path, path)
        unpack.stdin.close()
    run('scp', '-q', *[OUT / f'boot-{image}.bin' for image in IMAGES], *[OUT / f'disk-programs-{image}.tar' for image in IMAGES],
        OUT / 'boot.img.gz', f'{host}:{directory}/')
    out = OUT / 'out'
    out.mkdir(exist_ok=True)
    with open(out / 'run.log', 'wb') as log:
        status = subprocess.run(['ssh', '-o', 'BatchMode=yes', host, f'cd {shlex.quote(directory)}/tree && '
                                 f'python3 -u vaio/test-resident.py run {shlex.quote(directory)} {shlex.quote(base)}'],
                                stdout=log, stderr=subprocess.STDOUT).returncode
    with subprocess.Popen(['ssh', '-o', 'BatchMode=yes', host, f'tar -C {shlex.quote(directory)}/out -cf - .'],
                          stdout=subprocess.PIPE) as sender:
        subprocess.run(['tar', '-C', out, '-xf', '-'], stdin=sender.stdout, check=False)
    after = out / 'after-boot.img.gz'
    if after.exists():
        with gzip.open(after) as packed, open(out / 'after-boot.img', 'wb') as image:
            shutil.copyfileobj(packed, image)
        status_line = run(xp.SLOTS_HOST, out / 'after-boot.img', 0, str(xp.SLOTS_MIB << 8), 'status',
                          capture_output=True, text=True).stdout.strip()
        (out / 'after-boot-slots.txt').write_text(status_line + '\n')
        (out / 'after-boot.img').unlink()
        b = sha256(OUT / 'boot-B.bin')
        held = f'boot_sha256: Some("{b}")' in status_line and 'trial: false' in status_line
        print(f'boot.img after the run: {status_line}\nholds B in its boot slot, no trial: {"yes" if held else "NO"}')
        status = status or (0 if held else 1)
    print((out / 'run.log').read_text(errors='replace')[-4000:])
    return status


# ---- on HOST: the disk ----

def ntfs(path, mib, hidden, label):
    with open(path, 'wb') as volume:
        volume.truncate(mib << 20)
    subprocess.run(['/usr/sbin/mkntfs', '-F', '-Q', '-q', '-s', str(SECTOR), '-c', str(CLUSTER), '-p', str(hidden),
                    '-H', '255', '-S', '63', '-L', label, str(path)], check=True)


def ranges(start, lcns):
    """Byte ranges on the disk of a file's clusters, LCNS, on a volume at sector START, merged."""
    out = []
    for lcn in lcns:
        at = start * SECTOR + lcn * CLUSTER
        if out and out[-1][0] + out[-1][1] == at:
            out[-1][1] += CLUSTER
        else:
            out.append([at, CLUSTER])
    return out


def put_volume(disk, volume, at):
    """VOLUME's bytes into DISK at byte AT, leaving holes where it has 1 MiB of zeros."""
    with open(volume, 'rb') as source:
        offset = 0
        while chunk := source.read(1 << 20):
            if chunk.strip(b'\0'):
                disk.seek(at + offset)
                disk.write(chunk)
            offset += len(chunk)


def make_disk(directory, base, add_scratch=None):
    """vaio.disk in DIRECTORY, and what may change on it: {'data': ..., 'boot': ..., 'grubenv': ...} byte ranges."""
    sys.path.insert(0, str(ROOT / 'tools'))
    import disk
    import grub
    mf = load('fixtures', ROOT / 'user/filedisk/tools/make-fixtures.py')
    first = disk.FIRST_PARTITION
    c_sectors, d_sectors = C_MIB << 11, D_MIB << 11
    ext_start = first + c_sectors
    p5 = ext_start + first
    total = p5 + d_sectors + first
    # BASE's data.img with a user's file in /home, beside its own /oscar/bin/VERSION programs.
    start = directory / 'data-start.img'
    shutil.copyfile(Path(base) / 'data.img', start)
    (directory / 'user-file').write_text(USER_TEXT)
    (directory / 'debugfs-user').write_text(f'cd /{Path(USER_FILE).parent}\nwrite {directory / "user-file"} '
                                            f'{Path(USER_FILE).name}\n')
    subprocess.run(['/sbin/debugfs', '-w', '-f', directory / 'debugfs-user', start], check=True, capture_output=True)
    data = start.read_bytes()
    with gzip.open(directory / 'boot.img.gz') as packed:
        slots = packed.read()
    c, d = directory / 'c.ntfs', directory / 'd.ntfs'
    ntfs(c, C_MIB, first, 'VAIOXP')
    v = mf.Ntfs3g(c)
    v.create('/dross', directory=True, short='DROSS')
    env = xp.grubenv(dross_default='dross', dross_once=0)
    for path, content in (('/dross/grub.cfg', (SERIAL + xp.grub_cfg()).encode()), ('/dross/grubenv', env)):
        v.create(path)
        v.write(path, 0, content)
    # A non-resident, synthetic file on C: for the physical graph's copy3. Never read encoder firmware.
    for folder in ('/WINDOWS', '/WINDOWS/system32', '/WINDOWS/system32/drivers'):
        v.create(folder, directory=True)
    camera = '/WINDOWS/system32/drivers/SONYMCAP.DAT'
    v.create(camera)
    v.write(camera, 0, (b'not firmware' + bytes(CLUSTER))[:CLUSTER])
    grubenv = ranges(first, v.lcns('/dross/grubenv', 1))
    v.close()
    ntfs(d, D_MIB, p5, 'VAIOD')
    v = mf.Ntfs3g(d)
    for folder, short in (('/RECYCLER', None), ('/System Volume Information', 'SYSTEM~1'), ('/dross', 'DROSS')):
        v.create(folder, directory=True, short=short)
    allowed = {'grubenv': grubenv}
    for name, content in (('data', data), ('boot', slots)):
        path = f'/dross/{name}.img'
        v.create(path, short=f'{name.upper()}.IMG')
        v.write(path, 0, content, step=1 << 20)
        allowed[name] = ranges(p5, v.lcns(path, len(content) // CLUSTER))
    if add_scratch:
        allowed['scratch'] = ranges(p5, add_scratch(v))
    v.close()
    with tempfile.TemporaryDirectory() as scratch:
        files = grub.directory(scratch)
        # g2ldr's modules, and the serial line's for reading GRUB here.
        modules = disk.MODULES + [m for m in grub.G2LDR_MODULES if m not in disk.MODULES] + ['serial', 'terminal']
        core = grub.core_image(files, modules, '/dross', grub.G2LDR_CONFIG)
        table = disk.partition_table([(NTFS, first, c_sectors), (EXTENDED, ext_start, first + d_sectors)])
        boot, core = disk.embed((files / 'boot.img').read_bytes(), core, table)
    image = directory / 'vaio.disk'
    with open(image, 'wb') as whole:
        whole.truncate(total * SECTOR)
        whole.write(boot)
        whole.write(core)
        whole.seek(ext_start * SECTOR)
        whole.write(mf.boot_record([mf.mbr_entry(0, NTFS, p5 - ext_start, d_sectors)]))
        put_volume(whole, c, first * SECTOR)
        put_volume(whole, d, p5 * SECTOR)
    c.unlink()
    d.unlink()
    layout = {'sectors': total, 'c': [first, c_sectors], 'extended': [ext_start, first + d_sectors],
              'd': [p5, d_sectors], 'allowed': allowed}
    (directory / 'out/layout.json').write_text(json.dumps(layout))
    return image, layout


# ---- on HOST: QEMU and the stand-ins for the clock's alarm and the watchdog ----

class Machine:
    """QEMU, driven through one QMP connection: a switch-off is followed by a reset (the clock's alarm), unless it is
    the last; `reset` is the watchdog's."""

    def __init__(self, command, qmp_path, log):
        self.log, self.final, self.lock = log, False, threading.Lock()
        self.replies, self.watchdog_resets = [], 0
        self.process = subprocess.Popen(command, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
        for _ in range(100):
            try:
                self.socket = socket.socket(socket.AF_UNIX)
                self.socket.connect(str(qmp_path))
                break
            except OSError:
                time.sleep(0.1)
        else:
            raise SystemExit(f'QEMU: no QMP: {self.process.stderr.read().decode(errors="replace")}')
        self.reader = self.socket.makefile('rb')
        self.reader.readline()
        self.socket.sendall(b'{"execute": "qmp_capabilities"}\n')
        while 'return' not in json.loads(self.reader.readline()):
            pass
        self.ready = threading.Condition()
        threading.Thread(target=self.events, daemon=True).start()

    def events(self):
        while True:
            try:
                line = self.reader.readline()
            except ConnectionResetError:
                if not self.final:
                    raise
                return
            if not line:
                return
            message = json.loads(line)
            if 'event' in message:
                self.log(f'QEMU: {message["event"]} {json.dumps(message.get("data", {}))}')
                if message['event'] == 'SHUTDOWN' and message.get('data', {}).get('reason') != 'host-qmp-quit':
                    threading.Thread(target=self.switched_off, daemon=True).start()
            else:
                with self.ready:
                    self.replies.append(message)
                    self.ready.notify_all()

    def execute(self, command):
        with self.lock, self.ready:
            self.replies.clear()
            self.socket.sendall(json.dumps({'execute': command}).encode() + b'\n')
            if not self.ready.wait_for(lambda: self.replies, 30):
                raise RuntimeError(f'QMP {command}: no answer')
            return self.replies.pop()

    def switched_off(self):
        if self.final:
            self.log('QEMU: the last switch-off: quitting')
            try:
                self.execute('quit')
            except (OSError, RuntimeError):
                pass
            return
        time.sleep(3)
        self.log('clock alarm stand-in: switching the machine on again (system_reset, cont)')
        self.execute('system_reset')
        self.execute('cont')

    def reset(self):
        self.execute('system_reset')


def watchdog(machine, serial, log, done):
    """The ALi M7101 as GRUB arms it for a trial: a reset xp.TRIAL_WATCHDOG_SECONDS after a trial kernel starts,
    unless ali-watchdog has stopped it."""
    position, pending, armed = 0, b'', None
    while not done.is_set():
        if serial.exists():
            with open(serial, 'rb') as source:
                source.seek(position)
                more = source.read()
            position += len(more)
            *lines, pending = (pending + more).split(b'\n')
            for line in lines:
                text = line.decode(errors='replace')
                if 'boot: loader' in text and 'command line' in text:
                    armed = time.monotonic() if 'dross-boot-slot=trial' in text else None
                    log(f'watchdog stand-in: a start ({re.search(r"command line (.*)", text).group(1)}): '
                        + (f'armed for {xp.TRIAL_WATCHDOG_SECONDS} s' if armed else 'not armed'))
                elif 'ali-watchdog: trial confirmed' in text and armed:
                    armed = None
                    log('watchdog stand-in: stopped by ali-watchdog')
        if armed and time.monotonic() - armed > xp.TRIAL_WATCHDOG_SECONDS:
            armed = None
            log('watchdog stand-in: the trial was not confirmed in time: resetting the machine')
            machine.watchdog_resets += 1
            machine.reset()
        time.sleep(1)


def free_port():
    with socket.socket() as s:
        s.bind(('127.0.0.1', 0))
        return s.getsockname()[1]


def qemu_command(image, serial, qmp_path, port):
    return ['qemu-system-i386', '-machine', 'pc,accel=kvm', '-cpu', 'pentium,hypervisor=off', '-m', '112',
            '-drive', f'file={image},if=ide,index=0,media=disk,format=raw',
            '-vga', 'none', '-device', 'ati-vga,model=rv100',
            *[word for n, addr in enumerate(OHCI) for word in ('-device', f'pci-ohci,id=ohci{n},addr={addr}')],
            '-device', 'usb-kbd,bus=ohci0.0', '-device', 'usb-mouse,bus=ohci1.0',
            '-nic', 'none', '-device', 'rtl8139,addr=0x0b',
            '-netdev', f'user,id=cable,net={CABLE}.0/24,host={CABLE}.1,'
                       f'hostfwd=tcp:127.0.0.1:{port}-{CABLE}.2:22',
            '-device', 'e1000,netdev=cable,addr=0x0c',
            '-audio', 'none', '-serial', f'file:{serial}', '-monitor', 'none',
            '-qmp', f'unix:{qmp_path},server=on,wait=off', '-no-shutdown', '-display', 'none']


# ---- on HOST: the flow ----

def changed_sectors(before, after):
    out = []
    with open(before, 'rb') as a, open(after, 'rb') as b:
        offset = 0
        while True:
            x, y = a.read(1 << 20), b.read(1 << 20)
            if not x and not y:
                return out
            if x != y:
                out += [offset + s for s in range(0, max(len(x), len(y)), SECTOR) if x[s:s + SECTOR] != y[s:s + SECTOR]]
            offset += 1 << 20


def extract(image, spans, path):
    with open(image, 'rb') as disk, open(path, 'wb') as out:
        for start, length in spans:
            disk.seek(start)
            out.write(disk.read(length))


def run_there(directory, base):
    directory, base = Path(directory), Path(base)
    out = directory / 'out'
    if out.exists():
        # An earlier run's logs stay, under its time.
        out.rename(directory / f'out-{time.strftime("%Y%m%d-%H%M%S", time.localtime(out.stat().st_mtime))}')
    out.mkdir()
    events = out / 'events.log'
    started = time.monotonic()

    def log(line):
        text = f'[{time.monotonic() - started:7.1f}] {line}'
        print(text, flush=True)
        with open(events, 'a') as f:
            f.write(text + '\n')
    images = {}
    for name in IMAGES:
        folder = directory / 'images' / name
        folder.mkdir(parents=True, exist_ok=True)
        for there, here in ((f'boot-{name}.bin', 'boot.bin'), (f'disk-programs-{name}.tar', 'disk-programs.tar')):
            if (directory / there).exists():
                os.replace(directory / there, folder / here)
        for file in ('g2ldr', 'g2ldr.mbr', 'ssh-client'):
            shutil.copyfile(base / file, folder / file)
        artifacts = {file: {'bytes': (folder / file).stat().st_size, 'sha256': sha256(folder / file)}
                     for file in ('boot.bin', 'g2ldr', 'g2ldr.mbr', 'disk-programs.tar')}
        images[name] = {'source': json.loads((base / 'manifest.json').read_text())['source_sha'],
                        'directory': f'localhost:{folder}', 'image': {'artifacts': artifacts}}
        log(f'image {name}: boot.bin {artifacts["boot.bin"]["bytes"]} bytes, sha256 {artifacts["boot.bin"]["sha256"]}')
    sha = {name: images[name]['image']['artifacts']['boot.bin']['sha256'] for name in IMAGES}
    image, layout = make_disk(directory, base)
    before = directory / 'before.disk'
    subprocess.run(['cp', '--sparse=always', image, before], check=True)
    log(f'vaio.disk: {layout["sectors"]} sectors; C: at {layout["c"][0]}, D: (partition 5) at {layout["d"][0]}; '
        f'data.img in {len(layout["allowed"]["data"])} runs, boot.img in {len(layout["allowed"]["boot"])}')

    # tools/platform.py, pointed at QEMU's forwarded port.
    port = free_port()
    sys.path[:0] = [str(ROOT / 'desktop/tools')]
    import ship_boot
    plat = load('platform_tool', ROOT / 'tools/platform.py')
    plat.STATE = directory / 'state'
    shutil.rmtree(plat.STATE, ignore_errors=True)
    plat.VAIO_ADDRESS = '127.0.0.1'
    plat.say = lambda text: log(f'platform: {text}')
    to_dross = plat.dross_ssh
    plat.dross_ssh = lambda name, *command, timeout=10: [to_dross(name, timeout=timeout)[0], '-p', str(port),
                                                         *to_dross(name, *command, timeout=timeout)[1:]]
    to_ship = ship_boot.ssh_argv
    ship_boot.ssh_argv = lambda host, key, timeout=8: [to_ship(host, key, timeout)[0], '-p', str(port),
                                                        *to_ship(host, key, timeout)[1:]]
    plat.vaio_port = lambda number, timeout=3: probe(port, timeout) if number == 22 else 'silent'
    plat.keep_vaio_key('vaio', (base / 'ssh-client').read_bytes())

    serial, qmp_path = out / 'serial.log', directory / 'qmp.sock'
    qmp_path.unlink(missing_ok=True)
    command = qemu_command(image, serial, qmp_path, port)
    (out / 'qemu-command.txt').write_text(shlex.join(command) + '\n')
    machine = Machine(command, qmp_path, log)
    done = threading.Event()
    threading.Thread(target=watchdog, args=(machine, serial, log, done), daemon=True).start()
    steps, problems, at_grub = [], [], False

    def step(what, ok, detail=''):
        steps.append({'step': what, 'ok': bool(ok), 'detail': detail, 'at': round(time.monotonic() - started)})
        log(f'STEP {what}: {"ok" if ok else "FAILED"} {detail}')
        if not ok:
            problems.append(f'{what}: {detail}')

    def slots_now():
        state = plat.vaio_state('vaio')
        return state, state and state['slots']

    # Each image's disk programs: its id and its MARKED program's file in the store.
    programs = {name: plat.read_disk_programs(directory / 'images' / name / 'disk-programs.tar') for name in IMAGES}
    marked = {name: dict(line.split(' ') for line in programs[name][2].decode().splitlines())[MARKED] for name in IMAGES}
    for name in IMAGES:
        log(f'image {name}: disk programs {programs[name][0]}, {MARKED} {marked[name][:12]}')

    def started_app(program=MARKED, app=MARKED_APP):
        """Starts an app over SSH (open.sh), then closes it: the launcher's line for it."""
        mark = serial.stat().st_size
        plat.dross_command('vaio', f'open {app}', timeout=120)
        line, deadline = None, time.monotonic() + 60
        while line is None and time.monotonic() < deadline:
            found = re.findall(rf'launcher: started {program}\b[^\n]*', serial.read_bytes()[mark:].decode(errors='replace'))
            line = found[0].strip() if found else None
            time.sleep(1)
        plat.dross_command('vaio', f'close {app}', timeout=60)
        return line or 'no line'

    def disk_programs_there():
        """({image ids listed}, {store files}, {files in the first data.img's program folder}) on the running Dross's data
        disk."""
        answer = plat.dross_command('vaio', 'ls /disk/oscar/images; echo --; ls /disk/oscar/store; echo --; '
                                    f'ls /disk/{plat.VAIO_DISK_OLD}', timeout=60)
        lists, _, rest = (answer[1] if answer else '----').partition('--')
        store, _, older = rest.partition('--')
        return set(lists.split()), set(store.split()), set(older.split())

    def user_file_there():
        answer = plat.dross_command('vaio', f'cat /disk/{USER_FILE}')
        return answer and answer[1] == USER_TEXT, repr(answer)
    try:
        log(f'QEMU started (pid {machine.process.pid}); SSH forwarded from 127.0.0.1:{port}')
        deadline = time.monotonic() + 900
        state, slots = slots_now()
        while not slots and time.monotonic() < deadline:
            time.sleep(5)
            state, slots = slots_now()
        step('A boots from the boot slot', slots and slots['slot'] == 'boot' and slots['boot'][1] == sha['A'],
             f'{slots} {state and state["result"]}')
        # A second app already shipped into bin/VERSION, newer than any of these builds. Use the real linked ELF,
        # with a few bytes after its end to distinguish it from the copy in the store and the usual .source record.
        override = 'oscar-controls'
        own = dict(line.split() for line in programs['A'][2].decode().splitlines())[override]
        shipped = f'/disk/{plat.VAIO_DISK_OLD}/{override}'
        origin = images['A']['source']
        now = int(time.time())
        marker = 'resident-override'
        expected = f'{origin}, shipped at {now}, {len(programs["A"][1][own]) + len(marker)} bytes'
        copied = plat.dross_command('vaio', f'cp /disk/{plat.VAIO_DISK_STORE}/{own} {shipped} && printf {marker} >> '
                                    f'{shipped} && echo "{origin} {now}" > {shipped}.source && sync')
        step('a newer toolkit-linked override is in bin/VERSION', copied and copied[0] == 0, repr(copied))
        lists, store, first_copies = disk_programs_there()
        step("A starts from the machine build's store and program list",
             lists == {programs['A'][0]} and store == set(programs['A'][1]) and user_file_there()[0],
             f'{sorted(lists)}; {len(store)} programs; {user_file_there()[1]}')
        step("resourced finds the booted image's paged fonts",
             re.search(r'resourced: [1-9][0-9]* fonts from boot-image', serial.read_text(errors='replace')) is not None)
        line = started_app()
        step("A runs its toolkit-linked disk program", f'store/{marked["A"]}' in line, line)
        # A differs from BASE's boot.bin for this proof. The idempotent install associates its boot hash with the
        # existing list, as first_disk_programs does in a machine build.
        plat.install_vaio_dross('vaio', images['A'])

        t = time.monotonic()
        plat.install_vaio_dross('vaio', images['B'])
        installed = plat.installed_record('vaio')
        state, slots = slots_now()
        step('install B as a trial over SSH', installed['trial'] and installed['trial'].startswith(sha['B'])
             and slots['boot'][1] == sha['B'] and slots['previous'][1] == sha['A'],
             f'{time.monotonic() - t:.0f} s; {state["result"]}; {slots}')
        lists, store, older = disk_programs_there()
        step("install B filled the store with B's disk programs, left the first data.img's program folder as it was",
             lists == {programs['A'][0], programs['B'][0]} and store == set(programs['A'][1]) | set(programs['B'][1])
             and older == first_copies,
             f'lists {sorted(lists)}; {len(store)} files in the store; {len(older)} in {plat.VAIO_DISK_OLD}')
        step("install B left the user's file as it was", *user_file_there())

        t = time.monotonic()
        plat.run_vaio_dross('vaio', images['B'], 600)
        session = plat.active_session('vaio')
        state, slots = slots_now()
        step('run B: the trial start, confirmed', session and slots['slot'] == 'trial' and not slots['trial']
             and slots['boot'][1] == sha['B'] and state['result'].startswith('confirmed')
             and f'(sha256 {sha["B"]})' in state['result'],
             f'{time.monotonic() - t:.0f} s; ready {session and session.get("ready_seconds")} s; {state["result"]}')
        line = started_app()
        step(f"run B starts B's own {MARKED}", f'store/{marked["B"]}' in line, line)

        t = time.monotonic()
        plat.stop_vaio_dross('vaio', session)
        state, slots = slots_now()
        result = json.loads((Path(session['out']) / 'result.json').read_text())
        step('stop: back on B from the boot slot', not result['error'] and slots['slot'] == 'boot'
             and slots['boot'][1] == sha['B'], f'{time.monotonic() - t:.0f} s; {slots}')

        t = time.monotonic()
        plat.install_vaio_dross('vaio', images['C'])
        state, slots = slots_now()
        step('install C as a trial over SSH', slots['trial'] and slots['trial'].startswith(sha['C'])
             and slots['previous'][1] == sha['B'], f'{time.monotonic() - t:.0f} s; {state["result"]}')
        lists, store, older = disk_programs_there()
        step("install C sent C's changed program only and kept B's programs; the first data.img's folder is as it was "
             "(there was room)",
             lists == {programs['B'][0], programs['C'][0]} and store == set(programs['B'][1]) | set(programs['C'][1])
             and older == first_copies,
             f'lists {sorted(lists)}; {len(store)} files; {len(older)} in {plat.VAIO_DISK_OLD}')

        # boot-update moved B to previous.bin but this start still runs B. Asking for another install now must
        # leave both images (and their programs) as they are, even if the host has plenty of staging space.
        refused = ''
        try:
            plat.install_vaio_dross('vaio', images['D'])
        except SystemExit as error:
            refused = str(error)
        step('a second install before the trial starts leaves both slots and their apps unchanged',
             'another trial or rollback is pending' in refused and slots_now()[1] == slots
             and disk_programs_there() == (lists, store, older) and plat.installed_record('vaio')['boot_sha256'] == sha['C'],
             refused)

        def failing_trial(image, how, restarted):
            t, resets, mark = time.monotonic(), machine.watchdog_resets, serial.stat().st_size
            try:
                plat.run_vaio_dross('vaio', images[image], 600)
                failure = None
            except SystemExit as stopped:
                failure = str(stopped)
            state, slots = slots_now()
            said = serial.read_bytes()[mark:].decode(errors='replace')
            by_boot_update = 'boot-update: restarting the machine' in said and 'powerd is ending the session' in said
            step(f'run {image}: never boots OK; {how}, then GRUB loads B, and boot-update puts the slots back',
                 failure and 'did not boot OK' in failure and slots['slot'] == 'previous'
                 and slots['boot'][1] == sha['B'] and not slots['trial'] and state['result'].startswith('trial failed')
                 and by_boot_update == restarted and (machine.watchdog_resets - resets) == (0 if restarted else 1),
                 f'{time.monotonic() - t:.0f} s; boot-update restarted it: {by_boot_update}; watchdog resets: '
                 f'{machine.watchdog_resets - resets}; run said: {failure}; {state["result"]}')
            t = time.monotonic()
            restart_out = out / f'after-{image}'
            restart_out.mkdir()
            state, _ = plat.vaio_restart('vaio', restart_out, state)
            slots = state['slots']
            step('the next start: B from the boot slot', slots['slot'] == 'boot' and slots['boot'][1] == sha['B']
                 and not slots['trial'], f'{time.monotonic() - t:.0f} s; {slots}')
            plat.vaio_logs('vaio', restart_out)
            return state

        state = failing_trial('C', "boot-update's restart (the kernel's cycle)", True)
        line = started_app()
        step(f"C failed: the apps rolled back with the image, B's {MARKED} again", f'store/{marked["B"]}' in line, line)

        line = started_app(override, 'controls')
        step('the newer shipped override and its source record still win after rollback', expected in line, line)
        t = time.monotonic()
        plat.install_vaio_dross('vaio', images['D'])
        state, slots = slots_now()
        step('install D (no restart route: the watchdog\'s case) as a trial over SSH',
             slots['trial'] and slots['trial'].startswith(sha['D']) and slots['previous'][1] == sha['B'],
             f'{time.monotonic() - t:.0f} s; {state["result"]}')
        lists, store, older = disk_programs_there()
        step("install D kept the programs of D and B (the previous image) and removed C's",
             lists == {programs['B'][0], programs['D'][0]} and store == set(programs['B'][1]) | set(programs['D'][1]),
             f'lists {sorted(lists)}; {len(store)} files')
        state = failing_trial('D', "the watchdog's reset", False)
        lists, store, older = disk_programs_there()
        step("after the installs, the first data.img's program folder and the user's file are as they were",
             older == first_copies and user_file_there()[0],
             f'{len(older)} in {plat.VAIO_DISK_OLD}; {user_file_there()[1]}')

        # XP's entry, once: its loader isn't on this disk, so GRUB's error naming it is the sign it was chosen.
        t, mark = time.monotonic(), serial.stat().st_size
        plat.xp_telnet_answers = lambda timeout=3: b'xpldr' in serial.read_bytes()[mark:]
        plat.vaio_to_xp('vaio')
        machine.final = True
        at_grub = True
        tail = serial.read_bytes()[mark:].decode(errors='replace')
        step('Dross asks for XP once: GRUB\'s next start goes to XP\'s entry', 'xpldr' in tail
             and 'command line' not in tail.split('xpldr')[0].split('boot-update: other once')[-1],
             f'{time.monotonic() - t:.0f} s; GRUB: {[line.strip() for line in tail.splitlines() if "xpldr" in line][:2]}')
    except BaseException as error:
        step('the flow', False, f'stopped: {type(error).__name__}: {error}')
    finally:
        machine.final = True
        if at_grub:
            log('ending: QEMU quit at GRUB (Dross ended its session for the restart)')
            try:
                machine.execute('quit')
            except (OSError, RuntimeError):
                pass
        else:
            log('ending: a shell\'s poweroff over SSH')
            try:
                subprocess.run(plat.dross_ssh('vaio', 'sync; poweroff'), stdin=subprocess.DEVNULL, capture_output=True,
                               timeout=60)
            except subprocess.TimeoutExpired:
                pass
        try:
            machine.process.wait(240)
        except subprocess.TimeoutExpired:
            log('QEMU still running 4 minutes after the poweroff: quitting it')
            try:
                machine.execute('quit')
                machine.process.wait(30)
            except Exception:
                machine.process.kill()
                machine.process.wait()
        done.set()
        stderr = machine.process.stderr.read().decode(errors='replace')
        if stderr.strip():
            (out / 'qemu-stderr.txt').write_text(stderr)
        if plat.STATE.exists():
            shutil.copytree(plat.STATE / 'vaio', out / 'state', dirs_exist_ok=True,
                            ignore=shutil.ignore_patterns('keys', 'boot.bin', 'g2ldr', 'g2ldr.mbr'))

    # The disk QEMU left.
    sectors = changed_sectors(before, image)
    allowed = sorted(span for spans in layout['allowed'].values() for span in spans)
    starts = [start for start, _ in allowed]
    import bisect

    def inside(at):
        i = bisect.bisect_right(starts, at) - 1
        return i >= 0 and at + SECTOR <= allowed[i][0] + allowed[i][1]
    outside = [at for at in sectors if not inside(at)]
    by_file = {name: sum(1 for at in sectors if any(s <= at < s + n for s, n in spans))
               for name, spans in layout['allowed'].items()}
    step('the disk: bytes changed only inside data.img, boot.img and grubenv', not outside,
         f'{len(sectors)} sectors changed ({", ".join(f"{n} in {k}" for k, n in by_file.items())}), '
         f'{len(outside)} outside them{": " + str(outside[:8]) if outside else ""}')
    data = directory / 'after-data.img'
    extract(image, layout['allowed']['data'], data)
    fsck = subprocess.run(['/sbin/e2fsck', '-fn', str(data)], capture_output=True, text=True)
    (out / 'e2fsck.txt').write_text(fsck.stdout + fsck.stderr)
    step('data.img passes e2fsck -fn', fsck.returncode == 0, f'exit {fsck.returncode}')
    slots_after = directory / 'after-boot.img'
    extract(image, layout['allowed']['boot'], slots_after)
    with open(slots_after, 'rb') as source, gzip.open(out / 'after-boot.img.gz', 'wb', compresslevel=1) as packed:
        shutil.copyfileobj(source, packed)
    with open(image, 'rb') as disk:
        start, length = layout['allowed']['grubenv'][0]
        disk.seek(start)
        env = xp.parse_grubenv(disk.read(1024))
    step('grubenv on C: as GRUB left it', env.get('dross_tried', '').startswith(sha['D']) and env.get('dross_default') == 'dross'
         and env.get('dross_xp_seen') == '1' and not env.get('dross_next'), json.dumps(env))
    text = serial.read_text(errors='replace')
    starts_seen = re.findall(r'command line (?:Some\()?"([^"]*)"', text)
    (out / 'starts.txt').write_text('\n'.join(starts_seen) + '\n')
    log(f'kernel starts: {len(starts_seen)}: ' + '; '.join(starts_seen))
    for path in (data, slots_after, before, image):
        path.unlink(missing_ok=True)
    summary = {'passed': not problems, 'steps': steps, 'problems': problems, 'images': sha,
               'seconds': round(time.monotonic() - started)}
    (out / 'summary.json').write_text(json.dumps(summary, indent=2) + '\n')
    log('resident: ' + ('passed' if not problems else 'FAILED: ' + '; '.join(problems)))
    return 0 if not problems else 1


def probe(port, timeout):
    try:
        with socket.create_connection(('127.0.0.1', port), timeout=timeout):
            return 'open'
    except ConnectionRefusedError:
        return 'refused'
    except OSError:
        return 'silent'


def never_ok_image(boot_bin, path):
    """BOOT_BIN (a vaio build's boot.bin) as PATH, with an init that never reports booted OK: NEVER_OK before
    BOOTED_WORD in its init.conf, and a seed of its own."""
    sys.path[:0] = [str(ROOT / 'desktop/tools'), str(ROOT / 'rv64')]
    import pack
    graph = load('build_graph', ROOT / 'i586/build-graph.py')
    with tempfile.TemporaryDirectory() as scratch:
        kernel, bundle, fonts = boot_parts(graph, boot_bin, Path(scratch))
        trial = Path(scratch, 'bundle')
        trial.write_bytes(never_ok_bundle(boot_bin, pack, bundle))
        graph.boot_image(path, kernel, trial, fonts)


def never_ok_bundle(boot_bin, pack, bundle):
    modules = dict(pack.unpack(bundle))
    lines = modules['init.conf'].decode().split('\n')
    if lines.count(BOOTED_WORD) != 1:
        raise SystemExit(f'{boot_bin}: its init.conf has no one "{BOOTED_WORD}" line: not a resident vaio build')
    lines.insert(lines.index(BOOTED_WORD), NEVER_OK)
    modules['init.conf'] = '\n'.join(lines).encode()
    entries = [*sorted((name, data) for name, data in modules.items() if name not in ('entropy.seed', 'boot-epoch')),
               ('entropy.seed', os.urandom(32)), ('boot-epoch', str(int(time.time())).encode())]
    return pack.encode(entries)


def never_ok(boot_bin):
    """On the VAIO itself, Dross from D: running and no session: a trial that never boots OK, and the way back. Sends
    never_ok_image(BOOT_BIN) to the running Dross as a trial over SSH (ship_boot, boot-update), restarts into it, waits
    for boot-update to say it was not confirmed and restart the machine (powerd, the kernel's cycle: not the M7101's
    warm reset, which stops in the BIOS after USB), then for GRUB's previous image, whose boot-update puts the slots
    back, and restarts once more to see the boot image again. The kernel log of the trial's start must show
    boot-update's restart. installed.json stays as
    `cargo xtask install vaio` left it: BOOT_BIN should be the installed build's
    (~/.local/state/dross/platforms/vaio/installs/STAMP/boot.bin), so that the boot image is it again at the end."""
    sys.path[:0] = [str(ROOT / 'desktop/tools')]
    import ship_boot
    plat = load('platform_tool', ROOT / 'tools/platform.py')
    name = 'vaio'
    out = plat.STATE / name / 'never-ok' / time.strftime('%Y%m%dT%H%M%SZ', time.gmtime())
    out.mkdir(parents=True)
    events = out / 'events.log'
    started = time.monotonic()

    def log(line):
        text = f'[{time.monotonic() - started:7.1f}] {line}'
        print(text, flush=True)
        with open(events, 'a') as f:
            f.write(text + '\n')
    plat.say = lambda text: log(f'platform: {text}')
    if plat.active_session(name):
        raise SystemExit(f'{name} is running a session; cargo xtask stop {name} first')
    state = plat.vaio_state(name)
    if state is None:
        raise SystemExit(plat.vaio_unreachable(name))
    slots = state['slots']
    if slots is None or slots['trial'] or slots['rollback'] or not slots['boot']:
        raise SystemExit(f'{name}: not settled on D:\'s boot image ({slots}, {state["result"]!r}): nothing sent')
    installed = plat.installed_record(name) or {}
    if slots['boot'][1] != installed.get('boot_sha256') or sha256(boot_bin) != slots['boot'][1]:
        raise SystemExit(f'{name}: BOOT_BIN, installed record and settled boot slot must match: nothing sent')
    image = out / 'boot.bin'
    never_ok_image(boot_bin, image)
    sha = sha256(image)
    log(f'never-OK image of {boot_bin}: {image.stat().st_size} bytes, sha256 {sha}; boot image now '
        f'{slots["boot"][1][:12]}, installed {str(installed.get("boot_sha256"))[:12]}')
    result = ship_boot.ship_boot(f'root@{plat.VAIO_ADDRESS}', name, image, trial=True, restart=True,
                                 restart_after=False, key=plat.vaio_keys(name), stream=True, result_wait=600,
                                 log=lambda line: log(f'ship_boot: {line}'))
    log(f'boot-update: {result}')
    if not result.startswith(f'installed {sha} trial'):
        raise SystemExit(f'{name}: boot-update did not install the never-OK image as a trial: {result!r}')
    reported = plat.vaio_trial_reported(name, sha)
    if not plat.trial_reported(reported and reported['slots'], sha):
        raise SystemExit(f'{name}: the slots\' report never showed the never-OK trial: {reported}')
    steps = []

    def step(what, ok, detail):
        steps.append({'step': what, 'ok': bool(ok), 'detail': detail})
        log(f'STEP {what}: {"ok" if ok else "FAILED"} {detail}')
    state, seconds = plat.vaio_restart(name, out, reported)
    step('the trial starts', state['slots']['slot'] == 'trial', f'{seconds:.0f} s after the reboot; {state["slots"]}')
    # boot-update waits for init's word for a while, says so and restarts the machine; a trial it confirms would be
    # this tool's failure.
    t, gone = time.monotonic(), False
    while state['slots']['trial'] and 'not confirmed' not in state['result'] and time.monotonic() - t < 600:
        time.sleep(5)
        now = plat.vaio_state(name)
        if now is None:
            gone = True
            break
        state = now
    step('boot-update: not confirmed (or Dross already going down for its restart)',
         gone or 'not confirmed' in state['result'], f'{time.monotonic() - t:.0f} s; {state["result"]}')
    t = time.monotonic()
    state, _ = plat.vaio_restart_by_watchdog(name, out, state)
    slots = state['slots']
    step('the restart, then GRUB loads the previous image and boot-update puts the slots back',
         slots['slot'] == 'previous' and not slots['trial'] and state['result'].startswith('trial failed'),
         f'{time.monotonic() - t:.0f} s; {slots}; {state["result"]}')
    plat.vaio_logs(name, out)
    trial_log = (out / 'kernel.1.log').read_text(errors='replace') if (out / 'kernel.1.log').exists() else ''
    step("the trial's start ended by boot-update's restart, not the watchdog",
         'boot-update: restarting the machine' in trial_log and 'powerd is ending the session' in trial_log,
         f'kernel.1.log: {[line.split(";", 1)[-1] for line in trial_log.splitlines() if "boot-update: " in line][-3:]}')
    again = out / 'next-start'
    again.mkdir()
    state, seconds = plat.vaio_restart(name, again, state)
    slots = state['slots']
    step('the next start: the boot image, the installed build', slots['slot'] == 'boot' and not slots['trial']
         and slots['boot'][1] == installed.get('boot_sha256'), f'{seconds:.0f} s after the reboot; {slots}')
    plat.vaio_logs(name, again)
    passed = all(s['ok'] for s in steps)
    (out / 'summary.json').write_text(json.dumps({'passed': passed, 'steps': steps, 'image_sha256': sha}, indent=2)
                                      + '\n')
    log(f'never-ok: {"passed" if passed else "FAILED"}; logs in {out}')
    return 0 if passed else 1


def main():
    if sys.argv[1:2] == ['run'] and len(sys.argv) == 4:
        return run_there(sys.argv[2], sys.argv[3])
    if sys.argv[1:2] == ['never-ok'] and len(sys.argv) == 3:
        return never_ok(Path(sys.argv[2]))
    if len(sys.argv) != 4:
        raise SystemExit(__doc__)
    return remote(*sys.argv[1:])


if __name__ == '__main__':
    sys.exit(main())
