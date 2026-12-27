#!/usr/bin/env python3
"""Ships programs and the rest of the desktop to a running dross machine over SSH, with no new image. See README.md.

The machine's architecture chooses the build: the same program table for x86_64, AArch64, RISC-V and 32-bit x86 machines. A phone is reached
at its USB network's IPv6 link-local address, with the Mac's interface after a percent sign, as --host or OSCAR_HOST:
fe80::...%en7. Each phone has its own address, derived from its serial number; dross/phone/usb_host.py `phone_address`
gives it (or an older image's fixed one) for an interface and a USB serial."""
import argparse, hashlib, io, json, os, re, socket, stat, struct, subprocess, sys, tarfile, tempfile, time, urllib.request
from pathlib import Path

import app_catalog

desktop = Path(__file__).resolve().parents[1]
dross = desktop.parent
# The machines' architectures, by what `uname -m` says there, and the catalog platform whose list of programs
# `--apps` sends to each unless --platform names another (a phone is `phone`).
ARCHITECTURES = {'x86_64': 'x86_64', 'aarch64': 'aarch64', 'arm64': 'aarch64', 'riscv64': 'riscv64', 'i586': 'i586', 'm68k': 'm68k'}
PLATFORMS = {'x86_64': 'indite', 'aarch64': 'hallow', 'riscv64': 'five', 'i586': 'vaio', 'm68k': 'q800'}
PLATFORM = 'indite'
# The build inputs a platform's machines have (desktop/oscar/catalog.toml, `unless`): hallow's desktops run the AGX
# owner, so their Quake is the native one.
INPUTS = {'hallow': {'agx'}}
WITH = set()
# The browser ELF to ship (--browser), in place of the one desktop/browser/tools/build.py left in this tree.
BROWSER = None
# What a build needs in its environment for the architecture: the musl linker, and Zig for C in native programs.
MUSL_ENV = {}
# Program: what builds it and where it lands, for every app and helper the catalog (desktop/oscar/catalog.toml) ships
# on the architecture. A tuple is cargo's arguments, a path a program to run, and None is built elsewhere. The tray
# isn't in the launcher's list: the launcher starts it by itself, for the taskbar's status icons. `use_architecture`
# fills these for the machine being shipped to.
PROGRAMS = {}
# The desktop itself: a new one runs after a reboot.
CORE = {}
# What this tool can't build for an architecture yet, and why. Asking for one says so.
UNBUILT = {}


def tables(arch):
    """The program table for an architecture, from the catalog: the same programs, built for its targets."""
    none = app_catalog.NATIVE_TARGET[arch]
    native = desktop / f'target/{none}/release'
    NONE = tuple(app_catalog.native_target(arch))
    linux = app_catalog.linux_environment(arch) if arch in app_catalog.LINUX_TARGET else {}
    environment = {**linux, **app_catalog.native_environment(arch)}
    programs, unbuilt = app_catalog.ship_programs(arch)
    DESKTOP = ('-p', 'oscar-desktop-native', '--features', 'native', '--bins', *NONE)
    # Servo is built by browser/tools/build.py --arch ARCH (with its Mesa provider), which leaves the latest here.
    if arch != 'i586':  # The VAIO catalog excludes Servo: its JavaScript engine needs SSE2.
        programs['oscar-browser-window'] = (None, desktop / f'browser/target/{arch}')
        unbuilt.pop('oscar-browser-window', None)
    # The machine's Vulkan driver module (toolchain/driver-module): the launcher gives a shipped one to each GPU
    # program it starts from then on, in place of the one in the image.
    modules = dross / f'toolchain/target/modules/{arch}'
    if arch == 'aarch64':
        programs['vulkan-honeykrisp'] = (desktop / 'gpu/build-m2.py', modules)
    elif arch == 'x86_64':
        programs['vulkan-radv'] = (desktop / 'gpu/build-native.py', modules)
    # five's Cedar has no Vulkan driver (desktop/oscar/catalog.toml): nothing to ship there.
    # Built by another step: after the programs whose scripts make them.
    programs = dict(sorted(programs.items(), key=lambda item: item[1][0] is None))
    core = {
        'oscar-session': (DESKTOP, native),
        'oscar-windowd': (DESKTOP, native),
        'oscar-keyboard': (('-p', 'oscar-keyboard', '--features', 'native', '--bins', *NONE), native),
        'oscar-launcher': (('-p', 'oscar-launcher', '--features', 'native', '--bins', *NONE), native),
        'oscar-windowd-gpu': (desktop / 'gpu/build-musl.sh', desktop / 'target/gpu-musl/bin'),
    }
    if arch != 'x86_64':
        unbuilt['oscar-windowd-gpu'] = 'gpu/build-musl.sh builds the Radeon window server, for x86_64'
    return programs, core, environment, unbuilt


def use_architecture(arch):
    """Fills the tables for a machine's architecture, in place: other tools hold these dictionaries."""
    global PLATFORM, ARCH
    ARCH = arch
    programs, core, environment, unbuilt = tables(arch)
    for target, source in [(PROGRAMS, programs), (CORE, core), (MUSL_ENV, environment), (UNBUILT, unbuilt)]:
        target.clear()
        target.update(source)
    PLATFORM = PLATFORMS.get(arch, PLATFORM)


def native_programs(arch):
    """The programs of the table that are one native ELF built by cargo: what a boot image can carry for a machine with
    no root to ship to yet. Linux programs need unixd and a root."""
    programs, _, _, unbuilt = tables(arch)
    target = app_catalog.native_target(arch)[-1]
    return {name: recipe for name, recipe in programs.items()
            if name not in unbuilt and isinstance(recipe[0], tuple) and target in recipe[0]}


# Programs an image builder takes as an input rather than building with cargo: the browser (desktop/tools/browser_input.py).
BUILT_OUTSIDE = {'oscar-browser-window'}


def image_apps(name):
    """For a boot image that carries its programs as modules, with no root to ship them to yet (the catalog's `phone`
    platform: the phones and their QEMU twin): the programs the launcher lists, in its order, their build recipes, the
    files the launcher grants them as {module: (file, grant)}, and the build environment. The image carries the
    catalog's apps.conf for `name` too. The recipes leave out BUILT_OUTSIDE, which the builder takes as inputs."""
    arch = app_catalog.load()['platforms'][name]['arch']
    listed, carried = app_catalog.image_apps(name)
    programs = native_programs(arch)
    missing = set(carried) - programs.keys() - BUILT_OUTSIDE
    if missing:
        raise ValueError(f'{name} carries what cargo can\'t build here: {", ".join(sorted(missing))}')
    shipped = app_catalog.platform(name)
    grants = {g.module: (g.file, f'grant/{g.program}/{g.name}') for g in shipped.grants}
    # The launcher lists the catalog's apps for this image, in this order, rather than its built-in list.
    listing = dross / f'target/app-catalog/{name}-apps.conf'
    listing.parent.mkdir(parents=True, exist_ok=True)
    listing.write_bytes(app_catalog.apps_conf(name))
    grants['apps.conf'] = (listing, 'apps')
    environment = app_catalog.native_environment(arch)
    return listed, {n: programs[n] for n in carried if n not in BUILT_OUTSIDE}, grants, environment

use_architecture('x86_64')
# Every image's fonts (desktop_graph.fonts_pack).
FONTS = [*sorted((desktop / 'fonts').glob('*.ttf')), *sorted((desktop / 'fonts').glob('*.otf')),
         desktop / 'fonts/cjk/NotoSansCJKjp-Regular.otf', desktop / 'fonts/cjk/NotoSansCJKsc-Regular.otf']
DATA = {'lichess-pieces-attribution.md': desktop / 'lichess/assets/cburnett/ATTRIBUTION.md',
        'lichess-pieces-license.txt': desktop / 'lichess/assets/cburnett/LICENSE.txt'}
# Native services init runs from `service` lines (DRIVER-RESTART.md), when cargo's defaults (`-p NAME --bin NAME`
# in dross/) don't build them: the manifest, extra arguments and, if not NAME, the package and the binary.
SERVICES = {
    'virtiod': (dross / 'Cargo.toml', ('--features', 'native')),
    # The phone's modem service: `ship.py --restart modemd` hands the running modem to the new build.
    'modemd': (dross / 'Cargo.toml', ('--features', 'native')),
    # The data disk's server (the one desktop graph's `service fsd`): a stop hands its open files to the new build.
    'fsd': (dross / 'Cargo.toml', ()),
    'apple-pinctrl': (dross / 'user/apple-pinctrl/Cargo.toml', ('--features', 'native')),
    'apple-audio': (dross / 'Cargo.toml', ('--features', 'native,feedback-native')),
    'oscar-tray': (desktop / 'Cargo.toml', ('--features', 'native')),
    'oscar-settingsd': (desktop / 'Cargo.toml', ('--features', 'native')),
    # The phones' touchscreen driver, key worker and Bluetooth owner (desktop/oscar/platforms/phone.toml).
    'qcom-touchd': (dross / 'Cargo.toml', ('--features', 'native')),
    'phone-buttonsd': (dross / 'user/phone-buttonsd/Cargo.toml', ()),
    'btd': (dross / 'user/phone-btd/Cargo.toml', (), 'phone-btd', 'phone-btd'),
    # The phones' Wi-Fi owner, the modem's files and the vibration motor.
    'qcom-wland': (dross / 'Cargo.toml', ('--features', 'native')),
    'phone-modemd': (dross / 'Cargo.toml', ('--features', 'native')),
    'ufsd': (dross / 'Cargo.toml', ('--features', 'native')),
    'boot-slots': (dross / 'Cargo.toml', ('--features', 'native')),
    'spmid': (dross / 'Cargo.toml', ('--features', 'native'), 'qcom-pmic', 'spmid'),
    'phone-vibrad': (dross / 'user/phone-vibrad/Cargo.toml', ('--features', 'native')),
    # The 6T's pack gauge (phone.toml [features.charging]), which powerd's charge owner reads.
    'qcom-gauged': (dross / 'Cargo.toml', ('--features', 'native')),
    # The phones' USB console and network: restarting it drops the session that asked, and it comes back.
    'dwc3d': (dross / 'Cargo.toml', ('--features', 'native')),
    # five's drivers (desktop/oscar/platforms/five.toml); gpud is built by the dross toolchain, not here.
    'pcid': (dross / 'Cargo.toml', ('--features', 'native')),
    'nvmed': (dross / 'Cargo.toml', ('--features', 'native')),
    'rv-net': (dross / 'Cargo.toml', ('--features', 'native')),
}
# What `uname -m` says, to the target a native service builds for.
TRIPLES = {'aarch64': 'aarch64-unknown-none', 'x86_64': 'x86_64-unknown-none', 'riscv64': 'riscv64gc-unknown-none-elf'}
# Where init looks for a new build of a service (user/init/src/service.rs SHIPPED_DIR).
SERVICE_DIR = '/tmp/services'
KEY = Path.home() / '.config/oscar-webb3/key'
# What linux/tailnet/run.sh tested. Its published checksum: https://pkgs.tailscale.com/stable/tailscale_1.104.5_amd64.tgz.sha256
TAILSCALE_VERSION = '1.104.5'
TAILSCALE_SHA256 = '720cbbccbfc03d8b55df72afc19e5a72e31b0f65934700aa6fa38074d4ad7bf7'
# What linux/selfhost/fetch.py makes, in the order they'd go on a root.
TOOLS = ['rust.tar', 'alpine-cc.tar', 'rust-analyzer.tar']
# What --tools added, a path to a line, directories before what's in them. To take them out, go through it from the end.
TOOLS_LIST = '/oscar/tools-added.txt'
# More ways to reach a machine, for a test.
ssh_options = []
# Where the machines' host keys are kept. A phone image has its own host key at the same link-local address as every
# other image, so with that image's --key they are kept beside the key instead: one image's key can't refuse the next.
known_hosts = [Path.home() / '.ssh/known_hosts.oscar']


# The diskless q800 host transport (m68k/q800-console): a framed protocol on the session-owned serial B Unix
# socket. The guest side is user/q800-console/src/main.rs; init owns the uploaded files and keeps them across
# transport restarts. Only the session owner can open the socket; no guest program gets this handle.
Q800 = None
Q800_ENV = None
Q800_MAGIC, Q800_REPLY, Q800_VERSION = b'DQ8H', b'DQ8R', 1
Q800_HEADER = 52
Q800_REPLY_HEADER = 20
Q800_OP = {'hello': 1, 'put': 2, 'rollback': 3, 'remove': 4, 'list': 5, 'restart': 6}
Q800_MAX_PATH, Q800_MAX_RECORD, Q800_MAX_IMAGE = 255, 256, 8 << 20
Q800_STATUS = {0: 'ok', -1: 'invalid request or path', -2: 'image too large', -3: 'hash mismatch',
               -4: 'no such stored file or previous build', -5: 'deployment store full', -6: 'failed'}


class Q800Error(Exception):
    pass


def q800_status(code):
    return f'{Q800_STATUS.get(code, "unknown status")} ({code})'


class Q800Host:
    """The owner-local serial B hostlink to q800-console, speaking the framed protocol in ship.py's
    `--host /path/to/host.sock` (or `unix:/path`) mode."""

    def __init__(self, path):
        self.path = str(path)
        self.sock = None
        self.machine = None
        self.limits = (Q800_MAX_IMAGE, 48 << 20, 16)
        self.next_id = 1
        self.connect()

    def close(self):
        if self.sock is not None:
            try:
                self.sock.close()
            finally:
                self.sock = None

    def _recv_exact(self, length):
        data = bytearray()
        while len(data) < length:
            part = self.sock.recv(length - len(data))
            if not part:
                raise ConnectionError('hostlink closed the connection')
            data += part
        return bytes(data)

    def _raw(self, op, path=b'', record=b'', image=b'', sha=None):
        if len(path) > Q800_MAX_PATH or len(record) > Q800_MAX_RECORD or len(image) > Q800_MAX_IMAGE:
            raise Q800Error('hostlink request exceeds its path/record/image limit')
        request_id = self.next_id
        self.next_id += 1
        header = struct.pack('<4sBBHIHHI32s', Q800_MAGIC, Q800_VERSION, Q800_OP[op], 0, request_id,
                             len(path), len(record), len(image), sha or b'\0' * 32)
        self.sock.settimeout(300)
        self.sock.sendall(header)
        for part in (path, record, image):
            if part:
                self.sock.sendall(part)
        reply = self._recv_exact(Q800_REPLY_HEADER)
        magic, version, _, _, got_id, status, length = struct.unpack('<4sBBHIiI', reply)
        if magic != Q800_REPLY or version != Q800_VERSION or got_id != request_id or length > 16 << 20:
            raise ConnectionError('malformed hostlink reply')
        payload = self._recv_exact(length) if length else b''
        return status, payload

    def connect(self):
        self.close()
        sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        sock.settimeout(30)
        sock.connect(self.path)
        self.sock = sock
        try:
            status, payload = self._raw('hello')
            fields = payload.decode().split() if status == 0 else []
            if len(fields) < 5 or fields[:3] != ['dross-q800-host', '1', 'm68k']:
                raise Q800Error(f'unexpected hello (status {q800_status(status)}): {payload!r}')
            self.machine = fields[2]
            self.limits = tuple(int(value) for value in fields[3:6])
        except Exception:
            self.close()
            raise

    def request(self, op, path=b'', record=b'', image=b'', sha=None):
        if self.sock is None:
            self.connect()
        try:
            return self._raw(op, path, record, image, sha)
        except (OSError, ConnectionError):
            self.close()
            raise

    def hello(self):
        return self.request('hello')

    def put(self, path, content, record=None):
        status, payload = self.request('put', path.encode(), record or b'', content, hashlib.sha256(content).digest())
        if status != 0:
            raise Q800Error(f'{path}: {q800_status(status)}')
        return bool(payload and payload[0])

    def rollback(self, path):
        status, payload = self.request('rollback', path.encode())
        if status != 0:
            raise Q800Error(f'{path}: {q800_status(status)}')
        return bool(payload and payload[0])

    def remove(self, path):
        status, payload = self.request('remove', path.encode())
        if status != 0:
            raise Q800Error(f'{path}: {q800_status(status)}')
        return bool(payload and payload[0])

    def restart(self, name):
        status, _ = self.request('restart', name.encode())
        if status != 0:
            raise Q800Error(f'{name}: {q800_status(status)}')

    def list_records(self):
        status, payload = self.request('list')
        if status != 0:
            raise Q800Error(f'initctl list: {q800_status(status)}')
        if len(payload) % 96:
            raise Q800Error('initctl list reply is not whole records')
        records = []
        for at in range(0, len(payload), 96):
            record = payload[at:at + 96]
            if record[:4] != b'ICP1':
                raise Q800Error('initctl list reply has a bad record')
            status_value = struct.unpack_from('<i', record, 4)[0]
            last = record[8] == 2
            field = record[40:88].split(b'\0', 1)[0]
            try:
                name = field.decode('ascii')
            except UnicodeDecodeError:
                raise Q800Error('initctl list reply has a bad name')
            records.append({
                'status': status_value, 'last': last, 'kind': record[9], 'state': record[10],
                'shipped': bool(record[11]), 'number': struct.unpack_from('<I', record, 12)[0],
                'pid': struct.unpack_from('<Q', record, 16)[0], 'starts': struct.unpack_from('<Q', record, 24)[0],
                'code': struct.unpack_from('<q', record, 32)[0], 'name': name,
            })
        return records


def q800_path(host):
    """The serial B socket when --host names one (a path or unix:PATH), else None for SSH hosts."""
    if not host:
        return None
    if host.startswith('unix:'):
        return host[5:]
    try:
        mode = os.stat(host).st_mode
    except OSError:
        return None
    return host if stat.S_ISSOCK(mode) else None


def q800_environment():
    """The q800 cross-compile environment exported by m68k/toolchain/environment.py (parent builder's helper)."""
    global Q800_ENV
    if Q800_ENV is None:
        script = dross / 'm68k/toolchain/environment.py'
        if not script.is_file():
            raise Q800Error(f'{script} is missing: the q800 builder has not exported its cross-compile environment yet')
        result = subprocess.run([sys.executable, str(script)], cwd=dross, stdout=subprocess.PIPE, text=True)
        if result.returncode != 0:
            raise Q800Error(f'{script} failed with exit code {result.returncode}')
        try:
            Q800_ENV = json.loads(result.stdout)
        except json.JSONDecodeError as error:
            raise Q800Error(f'{script} did not print JSON: {error}')
    return Q800_ENV


def strip_m68k(path):
    """Keep loadable sections and symbols, drop DWARF as m68k/build-shared.sh does."""
    with tempfile.TemporaryDirectory() as scratch:
        out = Path(scratch) / 'stripped'
        subprocess.run(['m68k-elf-objcopy', '--strip-debug', str(path), str(out)], check=True)
        return out.read_bytes()


def protocol_version():
    return app_catalog.protocol_version()


def ssh_command(host, command):
    known = known_hosts[0]
    return ['ssh', '-o', 'BatchMode=yes', '-o', 'ConnectTimeout=5', '-o', 'StrictHostKeyChecking=accept-new',
            '-o', f'UserKnownHostsFile={known}', *ssh_options, f'root@{host}', command]


def remote(host, command, **kwargs):
    return subprocess.run(ssh_command(host, command), check=True, **kwargs)


def built(name, build, directory, *, env=None):
    """The program's bytes, stripped, as the launcher reads all of them at each start."""
    if name == 'oscar-browser-window' and BROWSER is not None:
        return stripped(BROWSER.read_bytes(), env=env)
    base = os.environ if env is None else env
    extra = q800_environment() if ARCH == 'm68k' else {}
    if isinstance(build, app_catalog.Recipe):
        # A catalog recipe (app_catalog.SCRIPT_BUILT): its script, with its environment, from dross/.
        subprocess.run(build.command, cwd=dross, check=True, stdout=subprocess.DEVNULL,
                       env={**base, **extra, **build.environment})
    elif isinstance(build, Path):
        subprocess.run([sys.executable, build] if build.suffix == '.py' else [build], check=True, stdout=subprocess.DEVNULL,
                       env={**base, **extra} if extra else env)
    elif build and isinstance(build[0], Path):
        # A build script and its arguments.
        subprocess.run([sys.executable, *map(str, build)], check=True, stdout=subprocess.DEVNULL,
                       env={**base, **extra} if extra else env)
    elif build:
        subprocess.run(['cargo', 'build', '--manifest-path', str(desktop / 'Cargo.toml'), '--release', *build], cwd=dross,
                       env={**base, **extra, **{key: value for key, value in MUSL_ENV.items()
                                                if not key.startswith('CARGO_TARGET_') or build[-1].endswith('musl')}},
                       check=True, stderr=subprocess.DEVNULL)
    path = directory / name
    if ARCH == 'm68k' and extra.get('CARGO_TARGET_DIR'):
        candidate = Path(extra['CARGO_TARGET_DIR']) / app_catalog.NATIVE_TARGET['m68k'] / 'release' / name
        if candidate.is_file():
            path = candidate
    if ARCH == 'i586':
        content, _ = i586_payload(path)
        return content
    if ARCH == 'm68k':
        return strip_m68k(path)
    return stripped(path.read_bytes(), env=env)


def i586_payload(path, *, companion=False):
    """The same Pentium instruction audit and packed bytes as the VAIO image. Check before stripping: the audit
    uses symbols to recognize its CPUID-gated MMX loops. Never publish a toolkit requirement without its provider."""
    import desktop_graph, toolkit
    sys.path.insert(0, str(dross / 'unix'))
    from architecture import ARCHITECTURES as targets
    target = targets['i586']
    data = path.read_bytes()
    if len(data) < 20 or not data.startswith(b'\x7fELF') or int.from_bytes(data[16:18], 'little') != 2:
        raise SystemExit(f'{path}: expected an i586 ELF executable')
    target.check_elf(data, path.name)
    target.check_instructions({path.name: data})
    notes = toolkit.program_notes(path)
    needs = [value for kind, value in notes if kind == toolkit.TOOLKIT_NOTE]
    ids = [value for kind, value in notes if kind == toolkit.TOOLKIT_ID_NOTE]
    if ids or (needs and (len(needs) != 1 or len(needs[0]) != toolkit.ID_BYTES)):
        raise SystemExit(f'{path}: not a program with a valid toolkit requirement')
    content = desktop_graph.packed_program(data)
    if not needs:
        return content, None
    if not companion:
        raise SystemExit(f'{path}: this program needs a toolkit; an init-owned override must be self-contained')
    provider = path.with_name(app_catalog.TOOLKIT)
    code = provider.read_bytes()
    target.check_elf(code, provider.name)
    kit_notes = toolkit.program_notes(provider)
    if [v for kind, v in kit_notes if kind == toolkit.TOOLKIT_ID_NOTE] != needs or toolkit.loadable_digest(provider, zero_id=needs[0]) != needs[0]:
        raise SystemExit(f'{path}: sibling {provider.name} does not match toolkit {needs[0].hex()}')
    target.check_instructions({provider.name: code})
    return content, (f'{app_catalog.TOOLKIT}.{needs[0].hex()}', desktop_graph.packed_program(code))


def put_program_file(host, name, path):
    """Ship a linked app from a normal i586 build, without changing the image or either boot slot. The provider is
    named by immutable identity and is visible first. Keep old identities: another app or .prev may still use one."""
    root = f'/oscar/bin/{protocol_version()}'
    content, kit = i586_payload(path, companion=name not in CORE and name not in SHIPPED_SERVICES)
    if kit:
        put(host, f'{root}/{kit[0]}', kit[1])
    put(host, f'{root}/{name}', content, keep=True, record=True)
    return len(content)


def stripped(data, *, env=None):
    """An executable without its symbols and debug sections (llvm-objcopy --strip-all), for any architecture."""
    sysroot = Path(subprocess.check_output(['rustc', '--print', 'sysroot'], text=True, env=env).strip())
    objcopy = next(sysroot.glob('lib/rustlib/*/bin/llvm-objcopy'))
    with tempfile.TemporaryDirectory() as scratch:
        given, out = Path(scratch) / 'given', Path(scratch) / 'out'
        given.write_bytes(data)
        subprocess.run([objcopy, '--strip-all', given, out], check=True)
        return out.read_bytes()


def source_record():
    """Beside each shipped program and app list, as NAME.source: the commit it was built from, and when it was shipped
    (seconds). An image built after that runs its own copy instead (init's and the launcher's %image-time,
    desktop/APPS.md); a build shipped after the image was built runs, whatever commit it came from."""
    sha = subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=dross, text=True).strip()
    dirty = subprocess.run(['git', 'diff', '--quiet', 'HEAD'], cwd=dross).returncode != 0
    return f'{sha}{"-dirty" if dirty else ""} {int(time.time())}\n'.encode()


def put(host, path, content, keep=False, mode=None, record=False):
    """Replaces a file whole, once what it names is on the disk and checked. False if it was already the same.
    `record`: write what it was built from beside it (NAME.source), kept and rolled back with it."""
    if Q800 is not None:
        try:
            return Q800.put(path, content, source_record() if record else None)
        except (Q800Error, OSError) as error:
            sys.exit(f'{path}: {error}')
    digest = hashlib.sha256(content).hexdigest()
    # A link (hallow's /oscar/apps.conf, into the programs folder on its disk) is written through, not replaced:
    # the launcher reads the file it names.
    # BusyBox readlink -f fails when the link's file doesn't exist yet, as on a first shipping: the links here are
    # absolute and one level deep, so plain readlink names the file.
    path = remote(host, f'if [ -L {path} ]; then readlink {path}; else echo {path}; fi', capture_output=True, text=True).stdout.strip() or path
    folder, name = path.rsplit('/', 1)
    new, previous = f'{folder}/.{name}.new', f'{path}.prev'
    there = remote(host, f'sha256sum {path} 2>/dev/null || true', capture_output=True, text=True).stdout.split()
    if there and there[0] == digest:
        if record:
            # The same bytes, perhaps from a newer commit: the record says so, so a newer image doesn't retire it.
            remote(host, f'cat > {path}.source.new && mv {path}.source.new {path}.source && sync', input=source_record())
        return False
    remote(host, f'mkdir -p {folder} && cat > {new}', input=content)
    arrived = remote(host, f'sha256sum {new}', capture_output=True, text=True).stdout.split()[0]
    if arrived != digest:
        remote(host, f'rm -f {new}')
        sys.exit(f'the copy of {path} on {host} differs: {arrived}, not {digest}')
    keeping = f'{{ ! test -e {path} || ln -f {path} {previous}; }} && ' if keep else ''
    if keep and record:
        keeping += f'{{ ! test -e {path}.source || ln -f {path}.source {path}.source.prev; }} && '
    chmod = f'chmod {mode} {new} && ' if mode else ''
    if record:
        remote(host, f'cat > {path}.source.new', input=source_record())
    # The record goes first: init and the launcher judge a new file by the record beside it.
    remote(host, f'{chmod}sync && {keeping}' + (f'mv {path}.source.new {path}.source && ' if record else '') + f'mv {new} {path} && sync')
    return True


def ship_missing(host):
    """What the machine's platform keeps on its disk rather than in its image (the catalog's `disk`), where it isn't
    there already with the same bytes: a fresh install's last step, safe to run again. The programs first, then a Linux
    root kept there (ship_linux_root), whose apps' data comes from their builds (Freedoom's with Doom's)."""
    folder = f'/oscar/bin/{protocol_version()}'
    shipped = app_catalog.platform(PLATFORM, WITH)
    programs = sorted(shipped.disk_programs)
    for program in programs:
        content = built(program, *{**CORE, **PROGRAMS}[program])
        if put(host, f'{folder}/{program}', content, keep=True, record=True):
            print(f'{program} shipped, {len(content)} bytes.')
        else:
            print(f'{program} is there already.')
    if shipped.linux_on_disk:
        ship_linux_root(host)
    print(f'{PLATFORM} has what its image keeps on the disk' + ('.' if programs or shipped.linux_on_disk else ': nothing.'))


def ship_linux_root(host):
    """The platform's Linux root (desktop_graph.linux_root) into desktop_graph.LINUX_ROOT_DIR on the machine's data
    disk: each file whose bytes differ from what is there, with every directory and link, in one tar stream; the files
    are checked there by hash and synced, and nothing there is removed. Then the machine links it in and copies its
    apps' data into the user's files (desktop/oscar/linux-root.sh), as it does at each boot."""
    import desktop_graph
    archive = desktop_graph.linux_root_archive(PLATFORM, dross / f'target/linux-root/{PLATFORM}')
    # Read once: another build may put a new archive in its place while this one is shipped.
    content = archive.read_bytes()
    top = desktop_graph.LINUX_ROOT_DIR
    with tarfile.open(fileobj=io.BytesIO(content)) as tar:
        members = list(tar)
        if any(m.islnk() or not (m.isfile() or m.isdir() or m.issym()) for m in members):
            sys.exit(f'{archive}: only files, directories and symbolic links can be shipped')
        sums = {m.name: hashlib.sha256(tar.extractfile(m).read()).hexdigest() for m in members if m.isfile()}
    # What the machine has: sha256sum's `HASH  PATH` for each file of the root that is there.
    there = remote(host, f'mkdir -p {top} && cd {top} && while IFS= read -r path; do sha256sum "$path" 2>/dev/null; done; true',
                   input='\n'.join(sums) + '\n', capture_output=True, text=True).stdout
    present = {line.split(None, 1)[1]: line.split(None, 1)[0] for line in there.splitlines() if '  ' in line}
    differing = {path for path, digest in sums.items() if present.get(path) != digest}
    if differing:
        receiver = subprocess.Popen(ssh_command(host, f'tar -xf - -C {top}'), stdin=subprocess.PIPE)
        sent = 0
        with tarfile.open(fileobj=io.BytesIO(content)) as tar, \
                tarfile.open(fileobj=receiver.stdin, mode='w|', format=tarfile.PAX_FORMAT) as out:
            for member in tar:
                if member.isfile() and member.name not in differing:
                    continue
                member.uid, member.gid, member.uname, member.gname = 0, 0, 'root', 'root'
                member.pax_headers = {}
                if member.isfile():
                    sent += member.size
                    out.addfile(member, tar.extractfile(member))
                else:
                    out.addfile(member)
        receiver.stdin.close()
        if receiver.wait() != 0:
            sys.exit(f'{host} refused part of the Linux root; run --missing again')
        there = remote(host, f'cd {top} && while IFS= read -r path; do sha256sum "$path"; done && sync',
                       input='\n'.join(sorted(differing)) + '\n', capture_output=True, text=True).stdout
        arrived = {line.split(None, 1)[1]: line.split(None, 1)[0] for line in there.splitlines() if '  ' in line}
        wrong = sorted(path for path in differing if arrived.get(path) != sums[path])
        if wrong:
            sys.exit(f'{len(wrong)} files of the Linux root differ on {host}, the first {top}/{wrong[0]}; run --missing again')
        print(f'Linux root: {len(differing)} of {len(sums)} files shipped to {top}, {sent >> 20} MiB, checked.')
    else:
        print(f'Linux root: all {len(sums)} files are there already.')
    linked = remote(host, f'test ! -f /{desktop_graph.LINUX_ROOT_SCRIPT} || sh /{desktop_graph.LINUX_ROOT_SCRIPT} {top} '
                          f'/{desktop_graph.USER_DATA} /disk{desktop_graph.FILES_ROOT}', capture_output=True, text=True).stdout
    print(linked.strip() or f'{host} has no /{desktop_graph.LINUX_ROOT_SCRIPT}: the root is linked in at its next boot')


def user_files(host):
    """Where the machine's user files are, as its SSH shell sees them: the folder the launcher serves as `files`,
    /disk/home on every data disk."""
    path = '/disk/home'
    if subprocess.run(ssh_command(host, f'test -d {path}')).returncode == 0:
        return path
    sys.exit(f'{host}: no user files at {path}')


def ship_data(host, app, directory):
    """An app's data into its folder of the user's files, as the catalog says (`data = {folder, from, into}`) and as
    app_catalog.install_data() puts it when an image builds the user's files: `--data quake DIR` copies DIR to
    Quake/id1. Files already there and the same are left alone; nothing there is removed."""
    sys.path.insert(0, str(Path(__file__).resolve().parent))
    import app_catalog
    data = app_catalog.load()['apps'].get(app, {}).get('data')
    if not data or 'from' not in data:
        sys.exit(f'{app}: the catalog gives it no data')
    source = Path(directory).expanduser().resolve()
    files = sorted(p for p in source.rglob('*') if p.is_file() and not any(part.startswith('.') for part in p.relative_to(source).parts))
    if not files:
        sys.exit(f'{source}: no files')
    root = f'{user_files(host)}/{data["folder"]}/{data["into"]}'
    changed = 0
    for path in files:
        changed += put(host, f'{root}/{path.relative_to(source).as_posix()}', path.read_bytes())
    print(f'{app}: {changed} of {len(files)} files shipped to {root}.')


def built_service(name, machine):
    """A native service built for the machine's architecture, compacted as the image builders do."""
    if machine == 'i586':
        sys.path.insert(0, str(dross / 'i586'))
        from vaio_programs import DRIVERS, SYSTEM
        recipes = {binary: (package, feature) for package, feature, binary in SYSTEM + DRIVERS['vaio'] + DRIVERS['vaio-vm']}
        if name not in recipes:
            sys.exit(f'{name}: not in the VAIO service recipes; use --file with its self-contained i586 ELF')
        package, feature = recipes[name]
        command = ['cargo', 'build', '--locked', '--release', *app_catalog.native_target(machine), '-p', package, '--bin', name]
        subprocess.run(command + (['--features', feature] if feature else []), cwd=dross, check=True,
                       env={**os.environ, **app_catalog.native_environment(machine)})
        return i586_payload(dross / 'target' / app_catalog.NATIVE_TARGET[machine] / 'release' / name)[0]
    if machine == 'm68k':
        manifest, extra, package, binary = (*SERVICES.get(name, (dross / 'Cargo.toml', ())), name, name)[:4]
        environment = {**os.environ, **app_catalog.native_environment('m68k'), **q800_environment()}
        subprocess.run(['cargo', 'build', '--locked', '--release', *app_catalog.native_target('m68k'),
                        '--manifest-path', str(manifest), '-p', package, '--bin', binary, *extra],
                       cwd=dross, check=True, env=environment)
        target = app_catalog.NATIVE_TARGET['m68k']
        path = Path(environment.get('CARGO_TARGET_DIR', manifest.parent / 'target')) / target / 'release' / binary
        return strip_m68k(path)
    triple = TRIPLES.get(machine)
    if not triple:
        sys.exit(f'no native target for {machine}')
    manifest, extra, package, binary = (*SERVICES.get(name, (dross / 'Cargo.toml', ())), name, name)[:4]
    subprocess.run(['cargo', 'build', '--manifest-path', str(manifest), '--release', '--target', triple,
                    '--config', 'profile.release.debug=0', '-p', package, '--bin', binary, *extra], cwd=dross, check=True)
    path = manifest.parent / 'target' / triple / 'release' / binary
    if machine == 'x86_64':
        # x86 programs ship stripped, as built() does; compact() is for the RV64 and AArch64 loaders.
        sysroot = Path(subprocess.check_output(['rustc', '--print', 'sysroot'], text=True).strip())
        objcopy = next(sysroot.glob('lib/rustlib/*/bin/llvm-objcopy'))
        with tempfile.NamedTemporaryFile() as stripped:
            subprocess.run([objcopy, '--strip-all', path, stripped.name], check=True)
            return Path(stripped.name).read_bytes()
    sys.path.insert(0, str(dross / 'rv64'))
    from module import compact
    return compact(path.read_bytes())


def service_starts(host, name, machine):
    """The VAIO console's replay isn't a service readiness oracle. Ask the running supervisor for the PID,
    start counter and the *actual* image kind; a successful restart can have fallen back to the built-in."""
    if Q800 is not None:
        try:
            records = Q800.list_records()
        except (Q800Error, OSError):
            return None
        return [(record['starts'], record['shipped']) for record in records
                if record['kind'] == 1 and record['name'] == name and record['state'] == 1]
    if machine == 'i586':
        try:
            result = remote(host, 'initctl list', capture_output=True, text=True, timeout=15)
        except (subprocess.CalledProcessError, subprocess.TimeoutExpired):
            return None
        if result.returncode != 0:
            return None
        return [(int(m[1]), bool(m[2])) for m in re.finditer(
            rf'^\s*\d+\s+service\s+[1-9]\d*\s+running\s+(\d+)\s+\S+\s+{re.escape(name)}( \(shipped\))?\s*$', result.stdout, re.M)]

    # The other platforms use the kernel log for start and image provenance.
    try:
        log = remote(host, 'test -x /usr/bin/kmsg && /usr/bin/kmsg || cat /tmp/boot.log 2>/dev/null', capture_output=True,
                     text=True, timeout=20).stdout
    except (subprocess.CalledProcessError, subprocess.TimeoutExpired):
        return None
    return [(int(run), bool(shipped)) for run, shipped in re.findall(rf'service {re.escape(name)}: start (\d+)(, shipped)?', log)]


# The desktop's own services, which init runs from a shipped build in /oscar/bin/VERSION (the one desktop graph).
TELEMETRYD = app_catalog.load()['apps']['telemetryd']['program']
SHIPPED_SERVICES = ('oscar-launcher', 'oscar-tray', 'oscar-settingsd', TELEMETRYD)


def restart_shipped(host, name):
    """Asks init to start a desktop service again from what is now in /oscar/bin (initctl restart): init starts a
    shipped build only when it starts a run. A machine without initctl took a new build up by itself."""
    if Q800 is not None:
        try:
            Q800.restart(name)
        except (Q800Error, OSError) as error:
            print(f'{name}: the restart request was not answered ({error})')
        return
    if remote(host, 'test -x /usr/bin/initctl && echo yes || true', capture_output=True, text=True).stdout.strip() != 'yes':
        return
    try:
        remote(host, f'/usr/bin/initctl restart {name}', capture_output=True, text=True, timeout=90)
    except (subprocess.CalledProcessError, subprocess.TimeoutExpired) as error:
        print(f'{name}: initctl did not answer ({type(error).__name__}); it starts from the shipped build at the next boot')


def reopen(host, program):
    """An app shipped while it is open runs the new build only once opened again: closes it (it can save first, as at
    its close button) and opens it again. Nothing if it wasn't open, or the machine has no `close`."""
    if Q800 is not None:
        return False
    if remote(host, 'test -x /usr/bin/close && echo yes || true', capture_output=True, text=True).stdout.strip() != 'yes':
        return False
    closed = subprocess.run(ssh_command(host, f'/usr/bin/close {program}'), capture_output=True, text=True, timeout=90)
    if closed.returncode != 0:
        return False
    remote(host, f'/usr/bin/open {program}', capture_output=True, text=True, timeout=90)
    return True


def cable_follower(host):
    """For a phone reached over its USB cable (`fe80::...%enN`): a function giving the host as it is now. A restarted
    dwc3d takes the device off the bus, and macOS may give it another interface when it comes back. The phone is told
    apart by its USB serial string (dross/phone/usb_host.py). Any other host stays as it is."""
    match = re.fullmatch(r'(fe80:[0-9a-f:]+)%(en\d+)', host)
    if not match:
        return lambda: host
    sys.path.insert(0, str(dross / 'phone'))
    import usb_host

    def devices():
        return [d for d in usb_host.listing(usb_host.ioreg) or []
                if d.get('idVendor') == usb_host.VENDOR and d.get('idProduct') == usb_host.PRODUCT]
    serial = next((d.get('USB Serial Number') for d in devices() if match[2] in usb_host.bsd_names(d)), None)

    def now():
        found = usb_host.find(devices(), serial)
        return f'{match[1]}%{found[1][0]}' if found and found[1] else host
    return now


def restart_service_q800(host, name, file, action='put'):
    """Ships, rolls back or removes a service on the diskless q800 through the serial B hostlink and
    verifies the new run (the shipped image, or the built-in after --remove)."""
    if action == 'put':
        try:
            if file:
                content = file.read_bytes()
            elif name == TELEMETRYD:
                content = built(name, *PROGRAMS[name])
            else:
                content = built_service(name, 'm68k')
        except Q800Error as error:
            sys.exit(f'{name}: {error}')
        if content[:4] != b'\x7fELF':
            sys.exit(f'{name}: not an ELF')
        if not valid_m68k_elf(content):
            sys.exit(f'{name}: not a 68040 m68k ELF (32-bit big-endian e_machine 4)')
    elif action not in ('rollback', 'remove'):
        sys.exit(f'{name}: unknown restart action {action}')
    before = max((run for run, _ in service_starts(host, name, 'm68k') or []), default=1)
    path = f'{SERVICE_DIR}/{name}'
    if action == 'rollback':
        try:
            if not Q800.rollback(path):
                sys.exit(f'{name}: no previous shipped build to roll back to')
        except (Q800Error, OSError) as error:
            sys.exit(f'{name}: {error}')
        print(f'{name}: rolled back to the previous shipped build; asking init to restart it.')
    elif action == 'remove':
        try:
            Q800.remove(path)
        except (Q800Error, OSError) as error:
            sys.exit(f'{name}: {error}')
        print(f'{name}: removed the shipped build; asking init to restart it.')
    else:
        try:
            changed = Q800.put(path, content, source_record())
        except (Q800Error, OSError) as error:
            sys.exit(f'{name}: {error}')
        if not changed:
            print(f'{name} on {host} is already this build; nothing to restart.')
            return
        print(f'{name} shipped, {len(content)} bytes; asking init to restart it.')
    try:
        Q800.restart(name)
    except Q800Error as error:
        sys.exit(f'{name}: initctl refused the restart: {error}')
    except OSError as error:
        print(f'{name}: the host socket dropped during the restart ({error}); reconnecting and checking')
    deadline = time.monotonic() + 90
    time.sleep(0.5)
    while time.monotonic() < deadline:
        starts = service_starts(host, name, 'm68k')
        if starts is not None:
            shipped = [run for run, new in starts if new and run > before]
            fresh = [run for run, _ in starts if run > before]
            if action == 'remove':
                if fresh:
                    print(f'{name} restarted: run {max(fresh)} (built-in).')
                    return
            elif shipped:
                print(f'{name} restarted: run {max(shipped)}.')
                return
            elif fresh:
                sys.exit(f'{name}: init started run {max(fresh)} with the built-in instead of the shipped build')
        time.sleep(1)
    sys.exit(f'{name}: no restart seen in 90 s; check the kernel log on {host}')


def valid_m68k_elf(content):
    """A 68040 m68k ELF: 32-bit, big-endian, e_machine 4 (EM_68K)."""
    return (len(content) >= 52 and content[:4] == b'\x7fELF' and content[4] == 1 and content[5] == 2
            and int.from_bytes(content[16:18], 'big') == 2 and int.from_bytes(content[18:20], 'big') == 4)


def restart_service(host, name, file):
    """Ships a new build of an init service and waits for init to stop the running one and start it."""
    if Q800 is not None:
        restart_service_q800(host, name, file)
        return
    machine = remote(host, 'uname -m', capture_output=True, text=True).stdout.strip()
    # Before the restart, while the phone is still on the bus under the interface named.
    follow = cable_follower(host)
    if machine == 'i586' and name in SHIPPED_SERVICES:
        sys.exit(f'{name}: ship it by program name for its persistent override; then restart with initctl')
    if file:
        content = i586_payload(file)[0] if machine == 'i586' else file.read_bytes()
    elif name == TELEMETRYD:
        content = built(name, *PROGRAMS[name])
    else:
        content = built_service(name, machine)
    if content[:4] != b'\x7fELF':
        sys.exit(f'{name}: not an ELF')
    # init logs a service's later runs; the first may have scrolled out of the log, so take the highest run seen.
    before = max((run for run, _ in service_starts(host, name, machine) or []), default=1)
    if not put(host, f'{SERVICE_DIR}/{name}', content, mode='755'):
        print(f'{name} on {host} is already this build; nothing to restart.')
        return
    print(f'{name} shipped, {len(content)} bytes; asking init to restart it.')
    # init looks at the shipped file when it starts a run. A driver that carries the link drops this session while
    # it restarts, so the answer may never come back: keep asking the log until the session is back.
    # initctl answers once every service running it (several, with %service= names) has started again.
    try:
        answer = remote(host, f'/usr/bin/initctl restart {name}', capture_output=True, text=True, timeout=90)
        if machine != 'i586':
            print(f'{name} restarted ({answer.stdout.strip() or "done"}).')
            return
        # Successful initctl acknowledges the request even if init fell back to the built-in.
        # Verify the running image, just as when SSH dropped during restart.
    except subprocess.CalledProcessError as error:
        if error.returncode != 255:
            sys.exit(f'{name}: initctl refused the restart: {(error.stdout or "").strip()} {(error.stderr or "").strip()}')
        print(f'{name}: the session dropped during the restart; watching the log')
    except subprocess.TimeoutExpired:
        print(f'{name}: initctl did not answer in 90 s; watching the log')
    deadline = time.monotonic() + 90
    while time.monotonic() < deadline:
        time.sleep(2)
        now = follow()
        if now != host:
            print(f'{name}: the phone is back at {now}')
            host = now
        shipped = [run for run, new in service_starts(host, name, machine) or [] if new and run > before]
        if shipped:
            print(f'{name} restarted: run {max(shipped)}.')
            return
    sys.exit(f'{name}: no restart seen in 90 s; check the kernel log on {host}')


def ship_launcher_for_apps(host):
    """A launcher leaves out what it can't read in the list of programs, and only one from since `files,network` can read
    that. Sends the new one along. It runs after a reboot, so until then those programs aren't listed."""
    lines = app_catalog.apps_conf(PLATFORM, WITH or INPUTS.get(PLATFORM, set())).decode().splitlines()
    fields = [line.split() for line in lines if line.strip() and not line.startswith('#')]
    if not any(',' in words[4] for words in fields):
        return False
    return put(host, f'/oscar/bin/{protocol_version()}/oscar-launcher', built('oscar-launcher', *CORE['oscar-launcher']), keep=True,
               record=True)


def gpud_client():
    """What connects a program's Vulkan to gpud. One older than gpud fails what it doesn't know as a lost device."""
    out = dross / 'target/linux/client'
    subprocess.run(['bash', 'client/build.sh', str(out)], cwd=dross.parent / 'driver', env={**os.environ, 'CC': 'zig cc -target x86_64-linux-musl'},
                   check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    return (out / 'libgpud_drm.so').read_bytes()


def boot_lines(machine):
    """What the machine's desktop runs, which init reads from the disk."""
    fonts = '\n'.join(f'  @/oscar/fonts/{font.name}=file/{font.name} \\' for font in FONTS)
    template = (desktop / f'oscar/desktop-{machine}.conf').read_text().replace('@FONTS@ \\', fonts)
    # init reads one line to a program: the backslashes are for reading this.
    return template.replace(' \\\n', ' ').replace('  ', ' ').replace('@VERSION@', protocol_version())


def tailscale_binaries():
    """The stock tailscaled and CLI, checked against the pinned hash. Nothing here runs them."""
    folder = desktop / f'target/tailscale-{TAILSCALE_VERSION}'
    archive = folder / f'tailscale_{TAILSCALE_VERSION}_amd64.tgz'
    if not archive.exists():
        folder.mkdir(parents=True, exist_ok=True)
        with urllib.request.urlopen(f'https://pkgs.tailscale.com/stable/{archive.name}', timeout=600) as response:
            data = response.read()
        partial = archive.with_suffix('.part')
        partial.write_bytes(data)
        partial.replace(archive)
    digest = hashlib.sha256(archive.read_bytes()).hexdigest()
    if digest != TAILSCALE_SHA256:
        sys.exit(f'{archive} has SHA-256 {digest}, not {TAILSCALE_SHA256}')
    with tarfile.open(archive) as tar:
        for name in ('tailscaled', 'tailscale'):
            member = tar.extractfile(f'tailscale_{TAILSCALE_VERSION}_amd64/{name}')
            yield name, member.read()


def ship_system(host, machine):
    version = protocol_version()
    missing = [str(path) for path in [*FONTS, *DATA.values(), KEY] if not path.exists()]
    if missing:
        sys.exit(f'missing: {" ".join(missing)}')
    changed = 0
    for name, (build, directory) in {**CORE, **PROGRAMS}.items():
        changed += put(host, f'/oscar/bin/{version}/{name}', built(name, build, directory), keep=True, record=True)
    changed += put(host, '/oscar/bin/gpud', (dross / 'target/linux/gpud').read_bytes(), keep=True)
    changed += put(host, '/usr/lib/libgpud-new.so', gpud_client(), keep=True)
    for font in FONTS:
        changed += put(host, f'/oscar/fonts/{font.name}', font.read_bytes())
    for name, path in DATA.items():
        changed += put(host, f'/oscar/data/{name}', path.read_bytes())
    changed += put(host, '/root/.oscar/webb3-key', KEY.read_bytes(), mode='600')
    changed += put(host, '/oscar/apps.conf', app_catalog.apps_conf(PLATFORM, WITH or INPUTS.get(PLATFORM, set())), record=True)
    changed += put(host, '/oscar/desktop.conf', boot_lines(machine).encode())
    for name, content in tailscale_binaries():
        changed += put(host, f'/oscar/bin/{name}', content, keep=True, mode='755')
    changed += put(host, '/etc/tailscale.sh', (desktop / 'oscar/tailscale.sh').read_bytes(), mode='755')
    print(f'{changed} files changed. Reboot to use them.')


def tool_files():
    """Each file, symbolic link and hard link in the tars, by the path it'd have under /, with the tar it's in. The first with a name wins."""
    directory = dross / 'target/selfhost'
    found = {}
    for name in TOOLS:
        if not (directory / name).exists():
            sys.exit(f'{directory / name} is missing: run linux/selfhost/fetch.py')
        with tarfile.open(directory / name) as tar:
            for member in tar:
                path = member.name.removeprefix('./').rstrip('/')
                if member.isfile() or member.issym() or member.islnk():
                    if path and not path.startswith('/') and '..' not in path.split('/') and '\n' not in path:
                        found.setdefault(path, name)
    return directory, found


def ship_tools(host):
    """Sends what's in the tool tars that isn't on the disk, and never replaces anything, as what's there may be in use. Returns how many
    files it sent."""
    directory, files = tool_files()
    parents = {'/'.join(path.split('/')[:depth]) for path in files for depth in range(1, path.count('/') + 1)}
    asked = '\n'.join(sorted(parents | set(files))) + '\n'
    absent = remote(host, 'while IFS= read -r path; do [ -e "/$path" ] || [ -L "/$path" ] || echo "$path"; done',
                    input=asked, capture_output=True, text=True).stdout.splitlines()
    new_directories = sorted(path for path in absent if path in parents)
    new_files = {path for path in absent if path in files}
    if not new_files:
        print(f'Nothing to send: all {len(files)} tool files are there.')
        return 0
    # Listed first, so that what's cut short can still be taken out.
    listed = '\n'.join([*new_directories, *sorted(new_files)]) + '\n'
    remote(host, f'mkdir -p {TOOLS_LIST.rsplit("/", 1)[0]} && cat >> {TOOLS_LIST} && sync', input=listed, text=True)
    # -k: what's appeared since it looked stays, and an error says so.
    receiver = subprocess.Popen(ssh_command(host, 'tar -xkf - -C /'), stdin=subprocess.PIPE)
    sums, sent = {}, 0
    with tarfile.open(fileobj=receiver.stdin, mode='w|', format=tarfile.PAX_FORMAT) as out:
        for path in new_directories:
            info = tarfile.TarInfo(path)
            info.type, info.mode = tarfile.DIRTYPE, 0o755
            out.addfile(info)
        for name in TOOLS:
            with tarfile.open(directory / name) as tar:
                for member in tar:
                    path = member.name.removeprefix('./').rstrip('/')
                    if path not in new_files or files[path] != name:
                        continue
                    new_files.discard(path)
                    member.name = path
                    member.uid, member.gid, member.uname, member.gname = 0, 0, 'root', 'root'
                    member.pax_headers = {}
                    if member.isfile():
                        content = tar.extractfile(member).read()
                        sums[path] = hashlib.sha256(content).hexdigest()
                        sent += len(content)
                        out.addfile(member, io.BytesIO(content))
                    else:
                        out.addfile(member)
    receiver.stdin.close()
    if receiver.wait() != 0:
        sys.exit(f'{host} refused some of it. What was meant to come is in {TOOLS_LIST}.')
    there = remote(host, 'while IFS= read -r path; do sha256sum "/$path"; done && sync', input='\n'.join(sums) + '\n',
                   capture_output=True, text=True).stdout
    arrived = {line.split(None, 1)[1].lstrip('/'): line.split(None, 1)[0] for line in there.splitlines()}
    wrong = [path for path, digest in sums.items() if arrived.get(path) != digest]
    if wrong:
        sys.exit(f'{len(wrong)} files differ on {host}, the first {wrong[0]}. What was meant to come is in {TOOLS_LIST}.')
    print(f'{len(listed.splitlines())} paths, {sent >> 20} MiB sent and checked. They are listed in {TOOLS_LIST}.')
    return len(listed.splitlines())


def ship_net_tools(host):
    """The catalog's command-line tools for the machine's platform, as its image carries them (curl, iperf3, the
    network applets, sftp-server for scp), built for its architecture. A root that has trusted roots keeps its own."""
    files, links = app_catalog.tool_root(PLATFORM)
    bundle = 'etc/ssl/certs/ca-certificates.crt'
    if bundle in files and remote(host, f'test -s /{bundle} && echo yes || true', capture_output=True,
                                  text=True).stdout.strip() == 'yes':
        del files[bundle]
    for place, (data, mode) in sorted(files.items()):
        changed = put(host, f'/{place}', data, keep=place.startswith('usr/'), mode=f'{mode:o}')
        print(f'/{place}: {"shipped" if changed else "already there"}')
    if links:
        remote(host, ' && '.join(f'ln -sf {target} /{place}' for place, target in sorted(links.items())))
        print('links: ' + ', '.join(f'/{place}' for place in sorted(links)))


def main():
    global PLATFORM
    parser = argparse.ArgumentParser(description=__doc__)
    # Every architecture's programs: the machine, and so its table, is only known once it answers.
    names = {name for arch in sorted(set(ARCHITECTURES.values())) for table in tables(arch)[:2] for name in table}
    parser.add_argument('program', nargs='?', choices=sorted(names))
    parser.add_argument('--host', default=os.environ.get('OSCAR_HOST'))
    parser.add_argument('--port', type=int, help='the SSH port, where it isn\'t 22 (a VM: aarch64/run-desktop.py --ssh PORT)')
    parser.add_argument('--key', type=Path, help="the private key for root there, if it isn't one ssh already offers "
                        "(a phone's: ~/.config/dross/oneplus-6{,t}/phone-client)")
    what = parser.add_mutually_exclusive_group()
    what.add_argument('--rollback', action='store_true', help='back to the version before')
    what.add_argument('--remove', action='store_true', help='back to the one built into the image, if any')
    what.add_argument('--apps', action='store_true', help='just the list of programs, which applies at once')
    parser.add_argument('--with', dest='inputs', action='append', default=[], metavar='INPUT',
                        help='a build input the machine\'s image had, for --apps (agx, browser); default: the platform\'s usual')
    parser.add_argument('--platform', help="the catalog platform whose list of programs --apps sends (default: hallow for "
                        "an AArch64 machine, indite for an x86_64 one; `phone` for a phone)")
    what.add_argument('--system', metavar='MACHINE', help='all of the desktop, for this machine')
    what.add_argument('--tools', action='store_true', help="the Rust, C, Git and language server files the machine lacks, replacing nothing")
    what.add_argument('--net-tools', action='store_true',
                      help="the catalog's command-line tools for the machine's platform (curl, iperf3, ping, nslookup, "
                           "traceroute, sftp-server for scp)")
    parser.add_argument('--restart', metavar='SERVICE', help='build a native service (a driver) for the machine, ship it '
                      'and wait for init to restart it with its device grants (DRIVER-RESTART.md); with --rollback or '
                      '--remove on q800, restore/remove its stored build and restart it')
    parser.add_argument('--file', type=Path, help='ship an existing ELF instead of building: a service with --restart, or an i586 app from a normal build (with its sibling oscar-toolkit if linked)')
    parser.add_argument('--browser', type=Path,
                        help='the browser ELF to ship, by name or with --missing (default the one '
                             'desktop/browser/tools/build.py --arch ARCH left in this tree)')
    what.add_argument('--missing', action='store_true',
                      help="what the machine's platform keeps on its disk rather than in its image (the catalog's `disk`, "
                           "such as the phone's browser), where it isn't yet: an install runs this after the first boot")
    what.add_argument('--test', metavar='ID', help="a test program from the catalog's [tests]: build it, ship it and put it "
                      "in the launcher's list unshown, for `open ID` there; --apps takes it off the list again")
    what.add_argument('--data', nargs=2, metavar=('APP', 'DIRECTORY'),
                      help="an app's data into its folder of the user's files, as the catalog places it: --data quake "
                           "DIR puts DIR's pak0.pak at Quake/id1/pak0.pak, beside what's already there")
    args = parser.parse_args()
    global BROWSER
    if args.browser:
        if not args.browser.is_file():
            parser.error(f'--browser: no file at {args.browser}')
        BROWSER = args.browser.resolve()
    if args.restart and not re.fullmatch(r'[a-zA-Z0-9_-]+', args.restart):
        parser.error('--restart takes a service name')
    if args.restart and any((args.apps, args.system, args.tools, args.net_tools, args.data, args.missing, args.test)):
        parser.error('--restart cannot be combined with --apps, --system, --tools, --net-tools, --data, --missing or --test')
    if args.restart and args.file and (args.rollback or args.remove):
        parser.error('--restart with --rollback/--remove takes no --file')
    if args.file and not args.restart and (not args.program or any((args.rollback, args.remove, args.apps, args.missing, args.test, args.data, args.tools, args.net_tools, args.system))):
        parser.error('--file needs --restart or a program to ship')
    if args.file and not args.file.is_file():
        parser.error(f'--file: no file at {args.file}')
    if args.platform:
        app_catalog.platform(args.platform)
    if not args.host:
        parser.error('set OSCAR_HOST or use --host')
    if args.key:
        ssh_options.extend(['-i', str(args.key.resolve()), '-o', 'IdentitiesOnly=yes'])
        known_hosts[0] = args.key.resolve().with_name(args.key.name + '.known_hosts')
    if args.port:
        ssh_options.extend(['-p', str(args.port)])
    if not (args.program or args.apps or args.system or args.tools or args.net_tools or args.restart or args.data
            or args.missing or args.test):
        parser.error('name a program, or use --apps, --system, --tools, --net-tools, --restart, --data, --missing or --test')
    # A q800 VM is reached over its session-owned serial B Unix socket; everything else uses SSH.
    global Q800
    sock_path = q800_path(args.host)
    if sock_path is not None:
        if Q800 is not None:
            Q800.close()
        try:
            Q800 = Q800Host(sock_path)
        except (OSError, Q800Error, ConnectionError) as error:
            sys.exit(f'{sock_path}: {error}')
        machine = Q800.machine
        if machine not in ARCHITECTURES:
            sys.exit(f'{sock_path} is {machine}: no program table for it')
        use_architecture(ARCHITECTURES[machine])
        record = '{"platform": "q800", "inputs": []}'
        replaced = 'It replaces the running one on the next restart.'
    else:
        # The same address may be the machine's Linux.
        running = remote(args.host, 'uname -r', capture_output=True, text=True).stdout
        if 'dross' not in running:
            sys.exit(f'{args.host} is running {running.strip()}, not dross')
        machine = remote(args.host, 'uname -m', capture_output=True, text=True).stdout.strip()
        if machine not in ARCHITECTURES:
            sys.exit(f'{args.host} is {machine}: no program table for it')
        use_architecture(ARCHITECTURES[machine])
        # What the machine says it is (/etc/dross-platform, written by the one desktop graph): its platform and inputs.
        record = remote(args.host, 'cat /etc/dross-platform 2>/dev/null || true', capture_output=True, text=True).stdout
        # A machine from the one desktop graph runs the launcher and the tray as services: a shipped build replaces them.
        replaced = 'It replaces the running one within a few seconds; open apps close.' if record.strip() else 'Reboot to use it.'
        if record.strip() and not args.platform:
            known = json.loads(record)
            # The i586 VM's machine record names its boot target; both target graphs use the VAIO app catalog.
            PLATFORM = 'vaio' if machine == 'i586' and known['platform'] == 'vaio-vm' else known['platform']
            WITH.update(known.get('inputs', []) or INPUTS.get(PLATFORM, set()))
    if args.platform:
        if app_catalog.load()['platforms'][args.platform]['arch'] != ARCHITECTURES[machine]:
            sys.exit(f'{args.host} is {machine}, and {args.platform} is not')
        PLATFORM = args.platform
    WITH.update(args.inputs)
    if Q800 is not None and (args.system or args.tools or args.net_tools or args.data or args.missing):
        sys.exit('q800 is diskless: ship a program, --apps, --restart, or --rollback/--remove; '
                 '--system, --tools, --net-tools, --data and --missing need a Linux root')
    if args.file and not args.restart and machine not in ('i586', 'm68k'):
        parser.error('shipping a prebuilt app is implemented for i586 and m68k')
    if args.program and args.program not in PROGRAMS and args.program not in CORE and args.program not in UNBUILT:
        sys.exit(f'{args.program} is not in the program table for {machine}')
    if args.program in UNBUILT and not (args.rollback or args.remove):
        sys.exit(f'{args.program} is not built for {ARCHITECTURES[machine]} yet: {UNBUILT[args.program]}')
    if (args.system or args.tools) and ARCHITECTURES[machine] != 'x86_64':
        sys.exit('--system and --tools ship the Mac Pro\'s desktop (its GPU server, boot lines and x86_64 tools); '
                 'ship programs to this machine one at a time')
    if args.net_tools:
        ship_net_tools(args.host)
        return
    if args.system:
        ship_system(args.host, args.system)
        return
    if args.tools:
        ship_tools(args.host)
        return
    if args.restart:
        action = 'rollback' if args.rollback else 'remove' if args.remove else 'put'
        if action != 'put':
            if Q800 is None:
                sys.exit('--restart with --rollback/--remove is implemented for the q800 hostlink only')
            restart_service_q800(args.host, args.restart, None, action)
        else:
            restart_service(args.host, args.restart, args.file)
        return
    if args.data:
        ship_data(args.host, *args.data)
        return
    if args.missing:
        if ARCH == 'i586' and PLATFORM == 'vaio':
            sys.exit("VAIO image-owned disk apps come with cargo xtask install vaio; name an app to ship a live override")
        if not record.strip() and not args.platform:
            sys.exit(f'{args.host} doesn\'t say its platform (/etc/dross-platform): give --platform')
        ship_missing(args.host)
        return
    if args.test:
        entry = app_catalog.test_entry(args.test)
        if entry.program not in PROGRAMS:
            sys.exit(f'{entry.program} is not built for {ARCHITECTURES[machine]}: {UNBUILT.get(entry.program, "no recipe")}')
        content = built(entry.program, *PROGRAMS[entry.program])
        put(args.host, f'/oscar/bin/{protocol_version()}/{entry.program}', content, keep=True, record=True)
        listed = app_catalog.apps_conf(PLATFORM, WITH or INPUTS.get(PLATFORM, set()))
        put(args.host, '/oscar/apps.conf', listed + (entry.line() + '\n').encode(), record=True)
        print(f'{entry.program} shipped, {len(content)} bytes. Start it there with `open {args.test}`; '
              f'ship.py --apps takes it off the list.')
        return
    if args.apps:
        reboot = ship_launcher_for_apps(args.host)
        put(args.host, '/oscar/apps.conf', app_catalog.apps_conf(PLATFORM, WITH or INPUTS.get(PLATFORM, set())), record=True)
        print('The list of programs is shipped. The launcher shows it when it next opens.')
        if reboot:
            restart_shipped(args.host, 'oscar-launcher')
            print(f'A new launcher went with it, as the list needs one. {replaced}')
        return
    folder = f'/oscar/bin/{protocol_version()}'
    path, previous = f'{folder}/{args.program}', f'{folder}/{args.program}.prev'
    after = (replaced if args.program in SHIPPED_SERVICES else 'Reboot to use it.' if args.program in CORE else
             'GPU programs opened from now on use it.' if args.program.startswith('vulkan-') else
             'Close it and open it again to use it.')
    if args.rollback:
        if Q800 is not None:
            try:
                Q800.rollback(path)
            except (Q800Error, OSError) as error:
                sys.exit(f'{args.program}: {error}')
        else:
            remote(args.host, f'test -e {previous} && mv {previous} {path} && '
                              f'{{ ! test -e {path}.source.prev || mv {path}.source.prev {path}.source; }} && sync')
        print(f'{args.program} rolled back. {after}')
    elif args.remove:
        if Q800 is not None:
            try:
                Q800.remove(path)
            except (Q800Error, OSError) as error:
                sys.exit(f'{args.program}: {error}')
        else:
            remote(args.host, f'rm -f {path} {previous} {path}.source {path}.source.prev && sync')
        print(f'{args.program} removed. {after}')
    else:
        if args.file:
            if machine == 'm68k':
                content = args.file.read_bytes()
                if not valid_m68k_elf(content):
                    sys.exit(f'{args.file}: not a 68040 m68k ELF')
                put(args.host, path, content, keep=True, record=True)
                size = len(content)
            else:
                size = put_program_file(args.host, args.program, args.file)
        else:
            content = built(args.program, *{**CORE, **PROGRAMS}[args.program])
            put(args.host, path, content, keep=True, record=True)
            size = len(content)
        if args.program not in SHIPPED_SERVICES and args.program not in CORE and not args.program.startswith('vulkan-') \
                and reopen(args.host, args.program):
            after = 'It was open: closed and opened again with this build.'
        print(f'{args.program} shipped, {size} bytes. {after}')
    if args.program in SHIPPED_SERVICES:
        restart_shipped(args.host, args.program)


if __name__ == '__main__':
    main()
