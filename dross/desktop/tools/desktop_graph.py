"""The one desktop graph: the init.conf every platform's desktop image runs (desktop/APPS.md).

The desktop is the same everywhere: the broker and its views, the user's files and the programs folder on the data
disk (fsd), the network (unix-netd), SSH, the session, the launcher and the tray as `service` lines that a shipped
build replaces on the running machine, and the catalog's apps with their grants. A platform adds only what its
devices need, from desktop/oscar/platforms/NAME.toml: channels, driver and service lines, and the words its drivers
add to the graph's lines (a broker rule for a service they register, a grant for the launcher). Optional devices are
feature groups there, enabled by name.

The Linux side sees the data disk at /disk, so the user's files are /disk/home and the programs folder /disk/oscar
(with /oscar a link to it) on every platform; /etc/dross-platform says so to tools/ship.py.
"""
from pathlib import Path
import hashlib
import json
import time
import os
import re
import subprocess
import sys
import tomllib

import app_catalog

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / 'user/init/tools'))
from init_conf_check import unsupervised  # noqa: E402

PLATFORMS = app_catalog.DESKTOP / 'oscar/platforms'
# On the data disk, as fsd serves them: the user's files and the programs folder ship.py writes.
FILES_ROOT, PROGRAMS_ROOT = '/home', '/oscar'
# The kernel log of this boot and the three before it (unix/probe/logd.c), on the data disk.
LOG_ROOT = '/log'
# The data disk is waited for, not required: a failed disk leaves the machine up and reachable over SSH, with the
# error in the log, rather than stopping the boot (and resetting) with nothing to read.
READY = 'wait fsready 60000'
# A launcher stop waits up to 20 s for a Quake session's supervisor; init gives it this long.
LAUNCHER_STOP_MS = 25000
# fsd's stop finishes what was asked (up to 8 s), writes back mapped files and unmounts: as long as the kernel gives the
# disks at the machine's end.
FSD_STOP_MS = 20000
# Words a platform or feature group may add to the graph's lines, and its own lines by where they go.
WORDS = ('broker', 'rules', 'tray-rules', 'settingsd-rules', 'fsd', 'netd', 'session', 'launcher', 'tray', 'settingsd')
# drivers: before the disk and network; disks: right after the data disk's fsd, before SSH, for another disk's server
# (one that serves a Unix mount must run before anything can touch that mount: a lookup there would wait on it, and
# init's own file lookups with it); services: once the disk has been waited for, before the network is;
# late: after the network wait, before the session; after-session; end: how the session ends. SSH starts before the
# disk is waited for, and neither the disk nor the network stops the boot.
LINES = ('channels', 'drivers', 'disks', 'services', 'late', 'after-session', 'end')
# `requires` enables other groups with this one; `add.PROGRAM` appends words to the line that starts PROGRAM.
# `tailscale-state`: where tailscaled keeps the node's keys, if not the data disk (TAILSCALE_STATE).
# `settings-store`: a system disk's fsd keeps settingsd's private `settings` store, so the data disk's doesn't.
KEYS = set(WORDS) | set(LINES) | {
    'requires', 'add', 'tailscale-state', 'settings-store',
    'replace-after-session', 'replace-end',
}
# settingsd's private store on the data disk, beside the user's files and hidden from them, where no system disk keeps it.
SETTINGS_ROOT = '/settings'
TAILSCALE_STATE = '/disk/.tailscale'
# The graph's own features, which a platform describes rather than spells out:
#   gpu: the platform's GPU driver, and a connection to it for the launcher;
#   gpu-session: the session composes on the GPU (oscar-windowd-gpu), with a connection of its own;
#   vulkan-driver: the platform's Vulkan driver module goes to the GPU's clients.
#   touch: an on-screen keyboard, for a platform whose catalog entry provides `touch` (the platform's [touch] words).
GRAPH_FEATURES = {'gpu', 'gpu-session', 'vulkan-driver', 'touch'}
# A platform's [gpu]: `driver` lines (in `driver-slot`, drivers by default; {serve} is every client's `serve` words),
# `channels`, a client's words (`client`, `channel`, `serve`; {client} is session or launcher), the Vulkan driver
# module's name, launcher provider profile, and words for a GPU `session` and `launcher`.
GPU_KEYS = {'driver', 'driver-slot', 'channels', 'client', 'channel', 'serve', 'vulkan-driver', 'profile', 'session', 'launcher'}


# Doom's IWAD, in its folder of the user's files, as the catalog installs it.
DOOM_IWAD = 'Doom/freedoom1.wad'
# The apps' data from this tree (app_catalog.tree_data), in the root, for a data disk no builder filled (hallow's, the
# Unmatched's): init copies what the user's files lack at every boot, and changes nothing that is there.
USER_DATA = 'usr/share/dross/user-data'
USER_DATA_SCRIPT = 'etc/user-data.sh'


# Packs (desktop/core pack): the image's catalog programs as one boot module, and its fonts as one file in its root, so
# a bootstrap message carries one handle for each however many there are. The fonts pack is the only copy of the fonts
# an image carries; the launcher and the tray are given it.
PROGRAMS_PACK = 'launcher-programs.pack'
PACK_WORDS = f'@module/{PROGRAMS_PACK}=programs-pack'
# The shared toolkit's module (desktop/tools/toolkit.py), which init finds by this name.
TOOLKIT_MODULE = 'oscar-toolkit'
FONTS_PACK = 'usr/share/fonts/fonts.pack'
FONTS_GRANT = f'@/{FONTS_PACK}=fonts-pack'
# The resource service's files besides the fonts (oscar_resources): CA roots, Scrawl's word list and Ladybird's data,
# as one pack in the root, or a module where there is no root (the phones).
RESOURCES_PACK = 'usr/share/dross/resources.pack'
# Linux programs' name servers: unixd makes this file from netd's DNS server (a lease's) each time it is read, as
# systemd-resolved keeps the file /etc/resolv.conf links to. tailscaled renames its own file over the link.
RESOLV_CONF = ('etc/resolv.conf', '/proc/net/resolv.conf')
RESOURCES_GRANT = f'@/{RESOURCES_PACK}=pack'
RESOURCES = {'ca/roots.pem': 'desktop/resources/ca/roots.pem', 'words/en.txt': 'desktop/scrawl/data/en-words.txt',
             'ladybird/resources': 'desktop/ladybird/target/resources/ladybird-resources'}



def hostname(name):
    """NAME, if it can be the machine's name in its DHCP requests (netd's %hostname): an RFC 1123 label, 1 to 63
    letters, digits and hyphens, not starting or ending with a hyphen, as netd sends nothing else."""
    if not re.fullmatch(r'[A-Za-z0-9]([A-Za-z0-9-]{0,61}[A-Za-z0-9])?', name):
        raise ValueError(f'{name!r} is not a host name: 1 to 63 letters, digits and hyphens, not starting or ending with a hyphen')
    return name


def pack(files, align=1):
    """{name: bytes} as one pack: DROSSPK1, a u32 count, then each name's u32 length, the name, and its u64 offset and
    size; the files follow, in order. With `align` (4096), each file starts on a page of the pack and zeroes fill the
    rest of its last page, so a reader can hand out a file as the pack's own pages (MEM_SLICE) with nothing of another
    file in them: the launcher a program, the resource service a font."""
    table = sum(20 + len(name.encode()) for name in files)
    header, data = bytearray(b'DROSSPK1' + len(files).to_bytes(4, 'little')), bytearray()
    start = -(-(12 + table) // align) * align
    for name, content in files.items():
        encoded = name.encode()
        offset = start + len(data)
        header += len(encoded).to_bytes(4, 'little') + encoded + offset.to_bytes(8, 'little') + len(content).to_bytes(8, 'little')
        data += content
        data += bytes(-len(data) % align)
    return bytes(header + bytes(start - len(header)) + data)


def unpack(blob):
    """A pack's {name: bytes}."""
    if blob[:8] != b'DROSSPK1':
        raise ValueError('not a launcher pack')
    count, at, files = int.from_bytes(blob[8:12], 'little'), 12, {}
    for _ in range(count):
        length = int.from_bytes(blob[at:at + 4], 'little')
        name = blob[at + 4:at + 4 + length].decode()
        offset = int.from_bytes(blob[at + 4 + length:at + 12 + length], 'little')
        size = int.from_bytes(blob[at + 12 + length:at + 20 + length], 'little')
        files[name] = blob[offset:offset + size]
        at += 20 + length
    return files


def packed_program(data):
    """A program as a launcher pack carries it: an executable stripped of symbols and debug sections, and a static
    AArch64 or RISC-V one also cut to the bytes it loads (rv64/module.py compact), as its own module would be. Anything
    else goes as it is."""
    import sys
    sys.path.insert(0, str(app_catalog.DROSS / 'rv64'))
    import ship
    from module import compact
    data = bytes(data)
    if len(data) < 64 or data[:4] != b'\x7fELF':
        return data
    data = ship.stripped(data)
    try:
        return compact(data)
    except ValueError:
        return data


def init_parts(shipped):
    """The unlisted desktop parts init runs: all but those the launcher starts itself (app_catalog.LAUNCHER_PARTS),
    which are its programs like the apps."""
    return {e.program for e in shipped.entries if not e.listed and e.id not in app_catalog.LAUNCHER_PARTS}


def launcher_packs(name, modules, inputs=(), catalog=None, align=1):
    """An image's modules with the launcher's programs pack: every catalog program it lists for `name` (and its helpers)
    moved from its own module into launcher-programs.pack, its files aligned to `align` (pack). `modules` maps a module
    name to its bytes or a path; a pack already there is folded in first, so a builder adding programs repacks."""
    def content(value):
        return value if isinstance(value, (bytes, bytearray)) else Path(value).read_bytes()
    modules = dict(modules)
    programs = unpack(content(modules.pop(PROGRAMS_PACK))) if PROGRAMS_PACK in modules else {}
    shipped = app_catalog.platform(catalog or name, inputs)
    unlisted = init_parts(shipped)
    for program in sorted(shipped.programs - unlisted):
        if program in modules:
            programs[program] = content(modules.pop(program))
    # The pack goes through the boot loader with the rest of the bundle, so it holds only what each program loads.
    modules[PROGRAMS_PACK] = pack({name: packed_program(data) for name, data in sorted(programs.items())}, align)
    return modules


def user_data(name, inputs=()):
    """{path in the root: bytes} of the apps' data from this tree, under USER_DATA, and the script that copies it."""
    return {USER_DATA_SCRIPT: (app_catalog.DESKTOP / 'oscar/user-data.sh').read_bytes(),
            **{f'{USER_DATA}/{path}': source.read_bytes() for path, source in app_catalog.tree_data(name).items()}}


def resources_pack(catalog=None, align=1):
    """The resource service's files (RESOURCES) as one pack, for RESOURCES_PACK, its files aligned to `align` (pack).
    With `catalog`, a platform's: Ladybird's resources (its upstream's, and the CJK faces it pins) only where the
    platform ships Ladybird."""
    resources = dict(RESOURCES)
    if catalog and 'ladybird' in app_catalog.platform(catalog).excluded:
        del resources['ladybird/resources']
    else:
        # Verify the pinned upstream and rebuild the deterministic bundle before
        # packaging, including when the browser programs come from the data disk.
        subprocess.run([sys.executable, str(app_catalog.DESKTOP / 'ladybird/resources/pack.py')],
                       cwd=app_catalog.DROSS, check=True, stdout=subprocess.DEVNULL)
    return pack({name: (app_catalog.DROSS / path).read_bytes() for name, path in resources.items()}, align)


def fonts_pack():
    """Every font an image carries (ship.FONTS) as one pack, for FONTS_PACK in its root."""
    import ship
    return pack({path.name: path.read_bytes() for path in ship.FONTS})


# What the browser is given besides its program: read-only files the launcher takes from the resource service and hands
# it, checked against their lengths and hashes. Grant -> (key, the file in this tree; the resource service has it too).
BROWSER_ASSETS = {'asset/tls-roots': ('tls-roots', RESOURCES['ca/roots.pem']),
                  'font/noto-sans': ('noto-sans', 'desktop/fonts/NotoSans-Regular.ttf'),
                  'font/noto-sans-bold': ('noto-sans-bold', 'desktop/fonts/NotoSans-Bold.ttf')}


def browser_words():
    """The launcher's words for the browser's assets: each one's length and hash."""
    words = []
    for role, (key, path) in BROWSER_ASSETS.items():
        data = (app_catalog.DROSS / path).read_bytes()
        if not 0 < len(data) <= 1 << 20:
            raise ValueError(f'{path}: {len(data)} bytes')
        kind = 'asset' if role.startswith('asset/') else 'font'
        words.append(f'%{kind}-bytes/{key}={len(data)} %{kind}-sha256/{key}={hashlib.sha256(data).hexdigest()}')
    return ' '.join(words)


def ssh_hostkey(name):
    """The platform's SSH host key (`ssh-hostkey`): its kind (openssh, dropbear or device) and path. A `device` key's
    folder is where the root's /etc/dropbear leads (phone/stage_unix.py), on the machine's own disk."""
    kind, path = platform_data(name).get('ssh-hostkey', 'openssh:/etc/test-hostkey').split(':', 1)
    if kind not in ('openssh', 'dropbear', 'device'):
        raise ValueError(f'{name}: ssh-hostkey {kind}:{path}')
    return kind, path


def platform_data(name):
    path = PLATFORMS / f'{name}.toml'
    if not path.is_file():
        raise ValueError(f'{name}: no desktop/oscar/platforms/{name}.toml')
    data = tomllib.loads(path.read_text())
    unknown = set(data) - {'arch', 'base', 'features', 'writable', 'gpu', 'touch', 'ssh-hostkey', 'boot-staging', 'disk', 'network-optional', 'display', 'display-rotation', 'native-only'}
    unknown |= {f'gpu.{key}' for key in set(data.get('gpu', {})) - GPU_KEYS}
    for group in [data.get('base', {}), *data.get('features', {}).values()]:
        unknown |= set(group) - KEYS
    if unknown:
        raise ValueError(f'{path}: unknown keys {sorted(unknown)}')
    display_rotation(data)
    return data


BOOT_DISPLAY = 'boot-display'


def display_rotation(data):
    rotation = data.get('display-rotation', 0)
    if type(rotation) is not int or rotation not in (0, 90):
        raise ValueError(f'unsupported display rotation: {rotation!r}')
    return rotation


def boot_display(name):
    """The kernel-only V1 property, independent of generated init.conf text."""
    return bytes((1, display_rotation(platform_data(name)) // 90))


def write_boot_display(name, directory):
    path = directory / BOOT_DISPLAY
    path.write_bytes(boot_display(name))
    return path


def touch_group(data):
    """The graph's touch feature: the session's on-screen keyboard and its client size (the platform's [touch])."""
    touch = data.get('touch', {})
    return {'channels': ['channel keyboard'],
            'session': joined('@keyboard=client/keyboard %mobile=1', touch.get('session', '')),
            'after-session': [joined('native oscar-keyboard @keyboard=window', touch.get('keyboard', ''))]}


def gpu_group(data, features, values):
    """The graph's GPU feature as a group: the platform's driver and a connection to it for each client."""
    gpu = data.get('gpu')
    if not gpu or 'gpu' not in features:
        if features & (GRAPH_FEATURES - {'touch'}):
            raise ValueError(f'{sorted(features & GRAPH_FEATURES)} need the platform\'s [gpu]')
        return {'launcher': '%graphics-provider=software'}
    clients = ['launcher', *(['session'] if 'gpu-session' in features else [])]
    module = gpu.get('vulkan-driver') if 'vulkan-driver' in features else None
    serve = ' '.join(gpu['serve'].format(client=c) for c in clients) if gpu.get('serve') else ''
    driver = [line.format(serve=serve, **values) for line in gpu.get('driver', [])]
    group = {'channels': [*gpu.get('channels', []), *([gpu['channel'].format(client=c) for c in clients] if gpu.get('channel') else [])],
             gpu.get('driver-slot', 'drivers'): driver,
             'launcher': joined(f"%graphics-provider={gpu['profile']}", gpu['client'].format(client='launcher'),
                                gpu.get('launcher', ''),
                                f'@module/{module}=vulkan-driver %vulkan-driver={module}' if module else '')}
    if 'gpu-session' in features:
        group['session'] = joined('@module/oscar-windowd-gpu=module/oscar-windowd-gpu', gpu['client'].format(client='session'),
                                  gpu.get('session', ''), f'@module/{module}=vulkan-driver' if module else '')
    # Braces are the platform's own words here, already filled.
    return {key: [line.replace('{', '{{').replace('}', '}}') for line in value] if isinstance(value, list)
            else value.replace('{', '{{').replace('}', '}}') for key, value in group.items()}


def groups(data, features, values=None):
    """The base group, the graph's GPU feature and the enabled feature groups, with those they require, in the order
    the file lists them."""
    features = set(features)
    gpu = gpu_group(data, features & GRAPH_FEATURES, values or {})
    touch = touch_group(data) if 'touch' in features else None
    features -= GRAPH_FEATURES
    available = data.get('features', {})
    enabled, pending = set(), list(features)
    while pending:
        name = pending.pop()
        if name not in available:
            raise ValueError(f'no such feature: {name}')
        if name not in enabled:
            enabled.add(name)
            pending += available[name].get('requires', [])
    return ([data.get('base', {}), *([gpu] if gpu else []), *([touch] if touch else [])]
            + [group for name, group in available.items() if name in enabled])


def tailscale_state(name, features=()):
    """Where /var/lib/tailscale leads on the platform with these features: a system disk's folder if one of its groups
    names one (`tailscale-state`), so the tailnet needs no data disk, else the data disk's .tailscale."""
    return next((group['tailscale-state'] for group in reversed(groups(platform_data(name), features))
                 if 'tailscale-state' in group), TAILSCALE_STATE)


def program(line):
    """The program a line starts, by name: `native /usr/lib/dross/modules/apple-smc ...` is apple-smc."""
    words = line.split()
    if len(words) < 2 or words[0] not in ('native', 'native-check', 'service', 'start', 'check'):
        return None
    return words[1].rsplit('/', 1)[-1]


def added(conf, selected, values):
    """Each group's `add.PROGRAM` words, on the line that starts PROGRAM; one such line must exist."""
    for group in selected:
        for name, more in group.get('add', {}).items():
            matches = [i for i, line in enumerate(conf) if program(line) == name]
            if len(matches) != 1:
                raise ValueError(f'add.{name}: {len(matches)} lines start it')
            conf[matches[0]] += ' ' + more.format(**values)
    return conf


def words(selected, key, values):
    return ' '.join(group[key].format(**values) for group in selected if group.get(key))


def lines(selected, key, values):
    """A group's lines for `key`; a line that is only `{NAME}` takes NAME's lines from `values` (a list)."""
    out = []
    for group in selected:
        for line in group.get(key, []):
            name = line[1:-1] if line.startswith('{') and line.endswith('}') and line.count('{') == 1 else None
            out += [part.rstrip() for part in values[name]] if name and isinstance(values.get(name), list) else [line.format(**values).rstrip()]
    return out


def phase_lines(selected, key, values):
    """A phase's lines, with an explicit feature replacement if present."""
    out = []
    replace = f'replace-{key}'
    for group in selected:
        if group.get(replace):
            out = []
        out += lines([group], key, values)
    return out


def overriding(line):
    """A line whose later `%KEY=` words replace earlier ones with the same key: a platform's own value wins."""
    words, keys = line.split(), {}
    for i, word in enumerate(words):
        if word.startswith('%') and '=' in word:
            keys[word.split('=', 1)[0]] = i
    return ' '.join(w for i, w in enumerate(words) if not (w.startswith('%') and '=' in w and keys[w.split('=', 1)[0]] != i))


def senders(conf):
    """`channel NAME +K` in a feature: K more senders on the platform's `channel NAME N` (init hands a channel's
    sender ends out first and its receiver last, so the count must match the lines that send on it)."""
    extra = {}
    for line in conf:
        found = re.fullmatch(r'channel (\S+) \+(\d+)', line)
        if found:
            extra[found[1]] = extra.get(found[1], 0) + int(found[2])
    out = []
    for line in conf:
        if re.fullmatch(r'channel \S+ \+\d+', line):
            continue
        found = re.fullmatch(r'channel (\S+)(?: (\d+))?', line)
        if found and found[1] in extra:
            line = f'channel {found[1]} {int(found[2] or 1) + extra.pop(found[1])}'
        out.append(line)
    if extra:
        raise ValueError(f'more senders for channels the platform has no line for: {sorted(extra)}')
    return out


def joined(*parts):
    return ' '.join(part for part in parts if part)


def unix_tools(arch, out):
    """The desktop's own Linux programs every image's root carries, built for `arch`: {path in the root: file}. logd
    keeps the kernel log on the disk; initctl is init's control from a root shell (/dev/initctl); settings reads and
    changes the desktop's settings (/dev/settings); wifi saves and joins networks through the Wi-Fi owner (/dev/wifi)."""
    root = app_catalog.DESKTOP.parent
    tools = {}
    for tool in ['logd', 'initctl', 'settings', 'wifi']:
        target = Path(out) / tool
        subprocess.run([str(root / 'unix/cc'), '-O2', '-static', str(root / f'unix/probe/{tool}.c'), '-o', str(target)],
                       env=dict(os.environ, DROSS_LINUX_ARCH=arch), check=True)
        tools[f'usr/bin/{tool}'] = target
    return tools


# Where a platform that keeps its Linux root on its data disk (the catalog's `disk` names app_catalog.LINUX_ROOT) has
# it, as the Linux side sees the disk; desktop/oscar/linux-root.sh links it into the boot root after the disk wait.
LINUX_ROOT_DIR = '/disk/linux'
LINUX_ROOT_SCRIPT = 'etc/linux-root.sh'


def linux_root(archive, name, arch, out):
    """Writes the desktop's Linux root, the same for every platform, into `archive` (an open tarfile): the Unix side's
    base root (unix/build.py: BusyBox, Dropbear, musl's loader and its libc names), the catalog's command-line tools in
    place of the base's at those places, the desktop's own scripts and programs (open, close, SSH's loop, logd,
    initctl, settings), the programs folder's link (/oscar), /etc/resolv.conf's link, and the apps' data for a data disk no builder filled.
    A platform's image adds what is its own: what it is (/etc/dross-platform), Tailscale, Mesa, the fonts. `out` is
    a directory for what this builds. Returns the base root's musl loader."""
    import io
    import tarfile
    base = app_catalog.DROSS / f'unix/target/{arch}/esp/modules/rootfs.tar'
    if not base.is_file():
        raise ValueError(f'no Unix root at {base}: run python3 unix/build.py --arch {arch}')
    # musl names its loader for its own name of the architecture (unix/architecture.py's `musl`): i386 for i586.
    machine = {'i586': 'i386'}.get(arch, arch)
    loader = f'lib/ld-musl-{machine}.so.1'
    tools = app_catalog.tool_root(name)
    replaced = set(tools[0]) | set(tools[1])
    with tarfile.open(base) as root:
        musl = root.extractfile(loader).read()
        for member in root:
            member.name = member.name.removeprefix('./')
            if member.name not in replaced:
                archive.addfile(member, root.extractfile(member) if member.isfile() else None)
    app_catalog.add_tools(archive, name, tools)

    def add(path, data, mode=0o644):
        entry = tarfile.TarInfo(path)
        entry.size, entry.mode = len(data), mode
        archive.addfile(entry, io.BytesIO(data))

    def link(path, target):
        entry = tarfile.TarInfo(path)
        entry.type, entry.linkname, entry.mode = tarfile.SYMTYPE, target, 0o777
        archive.addfile(entry)
    # A login shell's PATH (SSH), the terminal's (oscar-term): Six's tools and the like are in /usr/local/bin.
    add('etc/profile', b'export PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin\n')
    # tools/ship.py's side of the machine: the programs folder on the data disk at /oscar.
    link('oscar', '/disk' + PROGRAMS_ROOT)
    link(*RESOLV_CONF)
    oscar = app_catalog.DESKTOP / 'oscar'
    # The shell's `open APP` and `close APP` (unixd's /dev/open/APP).
    for path, source, mode in [('usr/bin/open', 'open.sh', 0o755), ('usr/bin/close', 'close.sh', 0o755),
                               ('etc/booted-ok.sh', 'booted-ok.sh', 0o644)]:
        add(path, (oscar / source).read_bytes(), mode)
    for path, built in unix_tools(arch, out).items():
        add(path, Path(built).read_bytes(), 0o755)
    for alias in ['libc.so', f'libc.musl-{machine}.so.1']:
        link('lib/' + alias, '/' + loader)
    # The apps' data from this tree, which init copies into the user's files the first time (Doom's IWAD), and
    # Freedoom's notices.
    for path, data in user_data(name).items():
        add(path, data)
    for notice in ['COPYING.txt', 'CREDITS.txt', 'CREDITS-MUSIC.txt']:
        add('usr/share/licenses/freedoom/' + notice, (app_catalog.DESKTOP / 'target/freedoom' / notice).read_bytes())
    return musl


def linux_root_archive(name, out):
    """The platform's Linux root alone (linux_root) as out/linux-root.tar, for a platform that keeps it on its data disk,
    where tools/ship.py --missing puts it. Safe to run several at once on one checkout (two phone twin checks): one
    build at a time holds out/.lock, since the catalog's tool builders share their own folders; each writes into a
    private folder under `out` and renames the finished archive into place, so a reader never sees half of one."""
    import fcntl
    import tarfile
    import tempfile
    out = Path(out)
    out.mkdir(parents=True, exist_ok=True)
    path = out / 'linux-root.tar'
    with open(out / '.lock', 'w') as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        with tempfile.TemporaryDirectory(prefix='build-', dir=out) as private:
            built = Path(private) / 'linux-root.tar'
            with tarfile.open(built, 'w', format=tarfile.PAX_FORMAT) as archive:
                linux_root(archive, name, app_catalog.load()['platforms'][name]['arch'], private)
            os.replace(built, path)
    return path


def build_time():
    """When the image is built (seconds), which init and the launcher compare with when a build was shipped
    (ship.py's NAME.source): a build shipped before this image was built gives way to the image's own."""
    return int(time.time())


def record(name, inputs=(), features=(), data=None):
    """/etc/dross-platform: what tools/ship.py needs to know of a machine, from the machine."""
    files, programs = FILES_ROOT, PROGRAMS_ROOT
    return (json.dumps({'platform': name, 'inputs': sorted(inputs), 'features': sorted(features),
                        'files': '/disk' + files, 'programs': '/disk' + programs}, indent=2) + '\n').encode()


def init_conf(name, *, source_sha, fonts=FONTS_GRANT, resources=RESOURCES_GRANT, features=(), inputs=(), values=None, start='terminal', tailscale=True,
              launcher_extra='', catalog=None, grant_prefix='@module/', read_only=False, packs=False, without=(),
              toolkit=False):
    """The platform's init.conf. `fonts` are the font grants of the launcher, the tray and the resource service (the
    root's fonts pack); `resources` the resource service's pack (resources_pack); `values` fill {NAME} in the
    platform's lines ({hostname}, the machine's name in its DHCP requests, is the platform's name unless given);
    `launcher_extra` is what the image adds for build inputs (the browser's checked assets). `toolkit`: the image carries
    the shared toolkit (module TOOLKIT_MODULE, desktop/tools/toolkit.py), which init lends the programs it starts and
    the launcher, given it, those it starts."""
    data = platform_data(name)
    rotation = display_rotation(data)
    native_only = data.get('native-only', False)
    # A driver that isn't a `service` line is a warning until ARCHITECTURE.md's Phase 7 (init_conf_check.py).
    for warning in unsupervised(data, f'{name}.toml'):
        print('warning: ' + warning, file=sys.stderr)
    values = {'hostname': hostname(name), **(values or {})}
    # A touch screen gets the on-screen keyboard (the catalog's `touch` capability).
    provides = app_catalog.load()['platforms'][catalog or name].get('provides', [])
    features = set(features) | ({'touch'} if 'touch' in provides else set())
    selected = groups(data, features, values)
    shipped = app_catalog.platform(catalog or name, inputs)
    files, programs = FILES_ROOT, PROGRAMS_ROOT
    version = app_catalog.protocol_version()
    # A launcher, tray, program or app list shipped before this image was built gives way to the image's own.
    when = build_time()
    image_time = f'%image-time={when}' if when else ''
    # `without`: programs left out of the image, so the launcher finds them only where they are shipped (a check); and
    # those the platform keeps on its disk (the catalog's `disk`), which the launcher finds there.
    unlisted = init_parts(shipped) | set(without) | shipped.disk_programs
    # Whether the catalog ships the shared status tray.
    tray = 'oscar-tray' in shipped.programs
    # The programs come in the launcher's pack (launcher_packs), unless a builder gives them one by one.
    apps = joined('@module/apps.conf=apps', PACK_WORDS if packs else
                  ' '.join(f'@module/{n}=module/{n}' for n in sorted(shipped.programs) if n not in unlisted))
    files_network_rules = 'programs:files,files:files,source:files,net/connect:network,net/resolve:resolver'
    rules = joined(words(selected, 'rules', values), '' if native_only else files_network_rules,
                   'desktop/settings:settings,desktop/resources:resources,desktop/telemetry:telemetry').replace(' ', ',')
    tray_rules = joined(words(selected, 'tray-rules', values), 'files:files,net/connect:network,desktop/settings:settings').replace(' ', ',')
    # settingsd's own view: its private store, the user's files (for the one-time import) and the owners it reaches
    # through the broker.
    settingsd_rules = joined(words(selected, 'settingsd-rules', values), 'settings:files,files:files').replace(' ', ',')
    settings_root = '' if any('settings-store' in group for group in selected) else f'%settings-root={SETTINGS_ROOT}'
    # `read_only`: the image mounts the data disk read-only and writes nothing to it: no logd, no folders made, no
    # Tailscale state, and fsd makes no links (desktop/APPS.md). For a disk that must not change until it's understood.
    writable = ' %writable=1' if data.get('writable', True) and not read_only else ''
    # Tailscale's state is on the data disk, which must then be writable, or on a system disk of the platform's own.
    state = next((group['tailscale-state'] for group in reversed(selected) if 'tailscale-state' in group), TAILSCALE_STATE)
    tailscale = tailscale and (bool(writable) or state != TAILSCALE_STATE)
    key_kind, key_path = ssh_hostkey(name)
    launch_channels = (['channel launch', 'channel services'] if native_only else
                       ['unix-instance-only', 'channel launch', 'channel fsadmin', 'channel services',
                        'channel init-programs', 'channel fsready', 'channel netready', 'channel netadmin'])
    conf = [*launch_channels,
            *(['channel tray', 'channel trayview'] if tray else []), 'channel settings', 'channel settingsadmin',
            'channel settingsview', 'channel resourcesadmin', 'channel telemetry-register', *lines(selected, 'channels', values),
            *([] if native_only else ['mount root /disk', 'netservice netservice']),
            joined('broker', '' if native_only else '@fsadmin=admin/files @netadmin=admin/net',
                   '@services=view/desktop', f'%rules/desktop={rules}',
                   '' if native_only else '@init-programs=view/init-programs %rules/init-programs=programs:files',
                   f'@trayview=view/tray %rules/tray={tray_rules}' if tray else '', '@settingsadmin=admin/settings',
                   f'@settingsview=view/settingsd %rules/settingsd={settingsd_rules}', '@resourcesadmin=admin/resources',
                   '@telemetry-register=register/telemetry %rules/telemetry=desktop/telemetry:telemetry',
                   words(selected, 'broker', values))]
    if native_only:
        conf += lines(selected, 'drivers', values) + lines(selected, 'services', values)
    else:
        conf += [
            f'files-directory init-programs programs {programs} /disk{programs}',
            *lines(selected, 'drivers', values),
            # The disk's blocks: a block device's channel (`disk`), or a service a platform's storage owner registers.
            # A service: `initctl restart fsd` or a shipped build stops it (it unmounts clean and hands its open files
            # to the next run) and starts it again; init keeps the mount channel open meanwhile (user/fsd/README.md,
            # "Restarting"). The stop gets FSD_STOP_MS for its unmount.
            overriding(joined(f'service fsd %stop-ms={FSD_STOP_MS}', data.get('disk', '@disk=block'), '@root=service @fsadmin=services @fsready=ready',
                              f'%files-root={files} %source-root={files} %programs-root={programs} %epoch=$boot-epoch',
                              settings_root,
                              # A read-only disk gets no links made (fsd still serves a root an existing link leads to).
                              ' '.join(w for w in words(selected, 'fsd', values).split()
                                       if not (read_only and w.startswith('%link=')))) + writable),
            *lines(selected, 'disks', values),
            joined('native unix-netd @ethernet=ethernet @netservice=service @netadmin=services @netready=ready',
                   words(selected, 'netd', values)),
            # SSH first, on every image: a root shell needs no data disk, so a disk that fails is one command to look
            # at. Dropbear is a service: init starts it again when it exits, as it does when it can't listen yet (no
            # network). Its host key (`ssh-hostkey`) is an OpenSSH one in the root (`openssh:PATH`, the default)
            # converted for it, or Dropbear's own (`dropbear:PATH`), or the machine's own (`device:FOLDER`): made on
            # its first connection in FOLDER on its disk, where the root's /etc/dropbear leads, and kept there.
            # Either is read from /tmp, which no disk holds, so the service needn't wait for one (init_conf_check).
            *([f'check /usr/sbin/dropbearconvert 0 openssh dropbear {key_path} /tmp/hostkey'] if key_kind == 'openssh' else []),
            *([f'check /bin/busybox 0 cp {key_path} /tmp/hostkey'] if key_kind == 'dropbear' else []),
            joined('service /usr/sbin/dropbear %unix=1 -F -s -p 22', '-R' if key_kind == 'device' else '-r /tmp/hostkey'),
            READY,
            # The machine's own host key's folder, once its disk is there.
            *([f'check /bin/busybox 0 mkdir -p {key_path}'] if key_kind == 'device' and writable else []),
            # The folder ship.py writes programs and the app list to; the launcher's shipped build is read from it.
            *([f'check /bin/busybox 0 mkdir -p /disk{programs}/bin/{version} /disk{files}'] if writable else []),
            # The apps' data the user's files lack (USER_DATA), in the background; nothing there is overwritten.
            *([f'start /bin/busybox sh /{USER_DATA_SCRIPT} /{USER_DATA} /disk{files}'] if writable else []),
            # A Linux root kept on the data disk, linked into the boot root, in the background: without one, nothing
            # else changes (desktop/oscar/linux-root.sh).
            *([f'start /bin/busybox sh /{LINUX_ROOT_SCRIPT} {LINUX_ROOT_DIR} /{USER_DATA} /disk{files}']
              if shipped.linux_on_disk else []),
            # The kernel log kept on the data disk across resets; init restarts it (a Unix program as a service).
            *([f'service /usr/bin/logd %unix=1 /disk{LOG_ROOT}'] if writable else []),
            *lines(selected, 'services', values),
            # What follows may want the network; without one it goes on, and says so. A machine with no cable most
            # of the time (a phone) doesn't wait for one at all.
            *([] if data.get('network-optional') else ['wait netready 30000'])]
    if tailscale and not native_only:
        # After the services, a system disk's `wait sysready` among them. tailscale.sh makes a system disk's folder
        # itself, waiting for the disk; the data disk's is made here.
        if state == TAILSCALE_STATE:
            conf += [f'check /bin/busybox 0 mkdir -p {state}', f'check /bin/busybox 0 chmod 700 {state}']
        conf += ['start /bin/busybox sh /etc/tailscale.sh']
    conf += lines(selected, 'late', values)
    # A feature may replace a base phase only explicitly. The rollback
    # qualification image omits the updater: after the durable stock report
    # and session startup it waits for the already-armed trial watchdog.
    conf += [
        # The shared read-only files apps reach as `resources` (oscar_resources): fonts, CA roots, word lists. Restarted
        # by init; its clients connect again through their views.
        joined('service oscar-resourced @resourcesadmin=admin', resources, fonts),
        joined(f'service oscar-telemetryd %shipped=/oscar/bin/{version}/oscar-telemetryd', image_time,
               '@telemetry-register=registrar @system-telemetry=sample'),
        # The one keeper of the desktop's settings (desktop/settings/DESIGN.md 7). Before the session, which takes the
        # other end of `settings`; a shipped build replaces it on the running machine.
        joined(f'service oscar-settingsd %shipped=/oscar/bin/{version}/oscar-settingsd', image_time,
               '@settings=window @settingsadmin=admin @settingsview=services', words(selected, 'settingsd', values)),
        joined('native oscar-session @module/oscar-windowd=module/oscar-windowd',
               '' if native_only else '@personality=unix-launch', '@seat=input @launch=launcher',
               # The window server, and an app the session starts itself, are linked against the image's toolkit.
               f'@module/{TOOLKIT_MODULE}=toolkit' if toolkit else '',
               '@tray=tray' if tray else '', '@settings=settings %app=none',
               # The firmware's framebuffer; a platform without one (`display = "scanout"`) gives the session a
               # display driver's scanout channel in its `session` words instead.
               '' if data.get('display') == 'scanout' else
               '@display=display %width=$display-width %height=$display-height %stride=$display-stride %format=$display-format',
               f'%rotation={rotation}' if rotation else '',
               # A phone's power key locks the screen, and holding it asks to shut down; elsewhere a press asks (the
               # launcher's power dialog).
               '%power-key=lock' if 'phone' in provides else '',
               words(selected, 'session', values)),
        # A build shipped to /oscar/bin/VERSION/oscar-launcher replaces this one on the running machine.
        overriding(joined(f'service oscar-launcher %shipped=/oscar/bin/{version}/oscar-launcher %stop-ms={LAUNCHER_STOP_MS}', image_time,
               # A shell's `open NAME`, and a Linux program that opens /dev/microphone, ask the session here; init
               # gives unixd the other end.
               '@launch=windowd @services=services',
               '' if native_only else '@unix-grants=shell-grants @personality=unix-launch', apps, fonts,
               f'@module/{TOOLKIT_MODULE}=toolkit' if toolkit else '',
               shipped.launcher_grants(grant_prefix), shipped.launcher_values(),
               # No proxy: apps name hosts, tailnet ones among them, through netd's resolver, and reach them over tailscale0.
               f'%start={start}' if start else '', '' if native_only else f'%source-path=/disk{files}', f'%image-commit={source_sha[:12]}',
               # Doom's IWAD is in its folder of the user's files (catalog.toml's `data`), as Quake's paks are.
               f'%epoch=$boot-epoch %iwad=/disk{files}/{DOOM_IWAD}', words(selected, 'launcher', values),
               launcher_extra)),
        *([joined(f'service oscar-tray %shipped=/oscar/bin/{version}/oscar-tray', image_time, '@tray=tray @trayview=services', fonts,
               words(selected, 'tray', values))] if tray else []),
        *phase_lines(selected, 'after-session', values),
        *([] if native_only else [f'check /bin/busybox 0 echo DROSS_SOURCE_SHA={source_sha}', 'check /bin/busybox 0 uname -m']),
        *phase_lines(selected, 'end', values)]
    return '\n'.join(added(senders(conf), selected, values)) + '\n'
