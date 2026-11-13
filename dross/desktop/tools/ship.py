#!/usr/bin/env python3
"""Ships programs and the rest of the desktop to a running dross machine over SSH, with no new image. See README.md.

The machine's architecture chooses the build: the same program table for x86_64 and AArch64 machines. A phone is reached
at its USB network's IPv6 link-local address, with the Mac's interface after a percent sign, as --host or OSCAR_HOST:
fe80::64:72ff:fe6f:7373%en7 (dross/phone/usb_host.py names the interface)."""
import argparse, hashlib, io, os, re, subprocess, sys, tarfile, tempfile, time, urllib.request
from pathlib import Path

desktop = Path(__file__).resolve().parents[1]
dross = desktop.parent
# The machines' architectures, by what `uname -m` says there.
ARCHITECTURES = {'x86_64': 'x86_64', 'aarch64': 'aarch64', 'arm64': 'aarch64'}
# What a build needs in its environment for the architecture: the musl linker, and a C compiler for native AArch64.
MUSL_ENV = {}
# Program: what builds it and where it lands. A list is cargo's arguments, a path a program to run, and None is built
# elsewhere. One table for every machine: `use_architecture` fills these two for the one being shipped to.
PROGRAMS = {}
# The desktop itself: a new one runs after a reboot.
CORE = {}
# What this tool can't build for an architecture yet, and why. Asking for one says so.
UNBUILT = {}


def tables(arch):
    """The program table for an architecture: the same programs, built for its targets."""
    none, linux = f'{arch}-unknown-none', f'{arch}-unknown-linux-musl'
    native, musl = desktop / f'target/{none}/release', desktop / f'target/{linux}/release'
    NONE, MUSL = ('--target', none), ('--target', linux)
    linker = f'CARGO_TARGET_{linux.upper().replace("-", "_")}'
    musl_env = {f'{linker}_LINKER': 'rust-lld', f'{linker}_RUSTFLAGS': '-C link-self-contained=yes'}
    if arch == 'aarch64':
        # The C in the TLS programs' dependencies, as aarch64/build-desktop.py compiles it for a native AArch64 program.
        musl_env.update({'CC_aarch64_unknown_none': str(desktop / 'tools/cc-native-aarch64'),
                         'AR_aarch64_unknown_none': str(desktop / 'tools/ar-native')})
    DESKTOP = ('-p', 'oscar-desktop-native', '--features', 'native', '--bins', *NONE)
    programs = {
        'oscar-scrawl': (('-p', 'oscar-scrawl', '--features', 'app', '--bins', *NONE), native),
        'oscar-notepad': (('-p', 'oscar-notepad', '--features', 'app', '--bins', *NONE), native),
        'oscar-six': (('-p', 'oscar-six', '--features', 'app', '--bins', *NONE), native),
        'six-run': (('-p', 'six-run', '--features', 'app', *MUSL), musl),
        'oscar-lichess': (('-p', 'oscar-lichess', '--no-default-features', '--features', 'app', '--bin', 'oscar-lichess', *NONE), native),
        'oscar-webb3': (('-p', 'oscar-webb3', '--no-default-features', '--features', 'app', '--bin', 'oscar-webb3', *NONE), native),
        'oscar-chat-gui': (('-p', 'oscar-chat', '--no-default-features', '--features', 'gui', '--bins', *NONE), native),
        'oscar-controls': (('-p', 'oscar-ui-native', '--features', 'native', '--bins', *NONE), native),
        'oscar-gps': (('-p', 'oscar-gps', '--features', 'app', '--bins', *NONE), native),
        'oscar-term': (('-p', 'oscar-term', '--features', 'oscar-term/app', *MUSL), musl),
        'oscar-doom': (None, musl),
        # Native, on the Vulkan driver module the machine grants: one binary per architecture.
        'oscar-quake': ((desktop / 'quake/build-native.py', '--arch', arch), dross / f'toolchain/target/build/{arch}-unknown-dross/release'),
        'oscar-quake-wgpu': (desktop / 'quake-wgpu/build-native.py', desktop / 'quake-wgpu/target/native-x86_64/bin'),
        'oscar-quake-session': (None, desktop / 'quake-wgpu/target/native-x86_64/bin'),
        'oscar-quakeserver': (desktop / 'quake-wgpu/server/build-musl.sh', desktop / 'quake-wgpu/server/target/musl-x86_64/bin'),
        'oscar-python': (dross / 'user/python/build.py', dross / f'target/micropython/cargo/{none}/release'),
        'oscar-terminal': (('-p', 'oscar-trash', '--features', 'app', '--bins', *NONE), native),
        # Not in apps.conf: the launcher starts it by itself, for the taskbar's status icons.
        'oscar-tray': (('-p', 'oscar-tray', '--features', 'native', '--bin', 'oscar-tray', *NONE), native),
        # Servo, built by browser/tools/build-m2.py (with its Mesa provider), which leaves the latest here.
        'oscar-browser-window': (None, desktop / 'browser/target/m2'),
    }
    # The machine's Vulkan driver module (toolchain/driver-module): the launcher gives a shipped one to each GPU
    # program it starts from then on, in place of the one in the image.
    modules = dross / f'toolchain/target/modules/{arch}'
    if arch == 'aarch64':
        programs['vulkan-honeykrisp'] = (desktop / 'gpu/build-m2.py', modules)
    else:
        programs['vulkan-radv'] = (desktop / 'gpu/build-native.py', modules)
    core = {
        'oscar-session': (DESKTOP, native),
        'oscar-windowd': (DESKTOP, native),
        'oscar-keyboard': (('-p', 'oscar-keyboard', '--features', 'native', '--bins', *NONE), native),
        'oscar-launcher': (('-p', 'oscar-launcher', '--features', 'native', '--bins', *NONE), native),
        'oscar-windowd-gpu': (desktop / 'gpu/build-musl.sh', desktop / 'target/gpu-musl/bin'),
    }
    unbuilt = {}
    if arch != 'aarch64':
        unbuilt['oscar-browser-window'] = 'Servo is built only for AArch64 so far (browser/tools/build-m2.py)'
    if arch != 'x86_64':
        # Each of these is built by a script that names x86_64, or by another machine's build. The AArch64 desktop
        # image (aarch64/build-desktop.py) builds Doom, Quake and Python for itself on a Linux host; nothing here does.
        for name, why in [('oscar-doom', 'built outside this tool, for x86_64'),
                          ('oscar-quake-wgpu', 'quake-wgpu/build-native.py builds for x86_64'),
                          ('oscar-quake-session', 'built with oscar-quake-wgpu, for x86_64'),
                          ('oscar-quakeserver', 'quake-wgpu/server/build-musl.sh builds for x86_64'),
                          ('oscar-python', 'user/python/build.py is run here without its architecture argument'),
                          ('oscar-windowd-gpu', 'gpu/build-musl.sh builds the Radeon window server, for x86_64')]:
            unbuilt[name] = why
    return programs, core, musl_env, unbuilt


def use_architecture(arch):
    """Fills the tables for a machine's architecture, in place: other tools hold these dictionaries."""
    programs, core, musl_env, unbuilt = tables(arch)
    for target, source in [(PROGRAMS, programs), (CORE, core), (MUSL_ENV, musl_env), (UNBUILT, unbuilt)]:
        target.clear()
        target.update(source)


def native_programs(arch):
    """The programs of the table that are one native ELF built by cargo: what a boot image can carry for a machine with
    no root to ship to yet. Linux programs need unixd and a root."""
    programs, _, _, unbuilt = tables(arch)
    return {name: recipe for name, recipe in programs.items()
            if name not in unbuilt and isinstance(recipe[0], tuple) and f'{arch}-unknown-none' in recipe[0]}


def image_apps(arch):
    """For a boot image of a machine with no root to ship to yet: the native programs of the table, in the order the
    launcher lists them, and the files the launcher grants them. One list for every such image."""
    source = (desktop / 'launcher/src/bin/oscar-launcher.rs').read_text()
    order = re.findall(r'module: "module/([a-z0-9-]+)"', source)
    programs = native_programs(arch)
    listed = [name for name in dict.fromkeys(order) if name in programs]
    grants = {'en-words.txt': 'grant/oscar-scrawl/file/en-words.txt', 'webb3-ca.pem': 'grant/oscar-webb3/ca',
              'lichess-ca.pem': 'grant/oscar-lichess/ca'}
    environment = {key: value for key, value in tables(arch)[2].items() if key.startswith(('CC_', 'AR_'))}
    return listed, programs, {name: (DATA[name], handle) for name, handle in grants.items()}, environment


use_architecture('x86_64')
FONTS = [*sorted((desktop / 'fonts').glob('*.ttf')), *sorted((desktop / 'fonts').glob('*.otf')),
         desktop / 'fonts/cjk/NotoSansCJKjp-Regular.otf']
DATA = {'en-words.txt': desktop / 'scrawl/data/en-words.txt', 'webb3-ca.pem': desktop / 'webb3/ca/roots.pem',
        'lichess-ca.pem': desktop / 'lichess/ca/roots.pem',
        'lichess-pieces-attribution.md': desktop / 'lichess/assets/cburnett/ATTRIBUTION.md',
        'lichess-pieces-license.txt': desktop / 'lichess/assets/cburnett/LICENSE.txt'}
# Native services init runs from `service` lines (DRIVER-RESTART.md), when cargo's defaults (`-p NAME --bin NAME`
# in dross/) don't build them: the manifest and extra arguments.
SERVICES = {
    'virtiod': (dross / 'Cargo.toml', ('--features', 'native')),
    'apple-pinctrl': (dross / 'user/apple-pinctrl/Cargo.toml', ('--features', 'native')),
    'oscar-tray': (desktop / 'Cargo.toml', ('--features', 'native')),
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


def protocol_version():
    return re.search(r'pub const VERSION: u16 = (\d+);', (desktop / 'core/src/protocol.rs').read_text())[1]


def ssh_command(host, command):
    known = Path.home() / '.ssh/known_hosts.oscar'
    return ['ssh', '-o', 'BatchMode=yes', '-o', 'ConnectTimeout=5', '-o', 'StrictHostKeyChecking=accept-new',
            '-o', f'UserKnownHostsFile={known}', *ssh_options, f'root@{host}', command]


def remote(host, command, **kwargs):
    return subprocess.run(ssh_command(host, command), check=True, **kwargs)


def built(name, build, directory, *, env=None):
    """The program's bytes, stripped, as the launcher reads all of them at each start."""
    if isinstance(build, Path):
        subprocess.run([sys.executable, build] if build.suffix == '.py' else [build], check=True, stdout=subprocess.DEVNULL, env=env)
    elif build and isinstance(build[0], Path):
        # A build script and its arguments.
        subprocess.run([sys.executable, *map(str, build)], check=True, stdout=subprocess.DEVNULL, env=env)
    elif build:
        subprocess.run(['cargo', 'build', '--manifest-path', str(desktop / 'Cargo.toml'), '--release', *build], cwd=dross,
                       env={**(os.environ if env is None else env), **{key: value for key, value in MUSL_ENV.items()
                                                                        if key.startswith(('CC_', 'AR_')) or build[-1].endswith('musl')}},
                       check=True, stderr=subprocess.DEVNULL)
    sysroot = Path(subprocess.check_output(['rustc', '--print', 'sysroot'], text=True, env=env).strip())
    objcopy = next(sysroot.glob('lib/rustlib/*/bin/llvm-objcopy'))
    with tempfile.NamedTemporaryFile() as stripped:
        subprocess.run([objcopy, '--strip-all', directory / name, stripped.name], check=True)
        return Path(stripped.name).read_bytes()


def put(host, path, content, keep=False, mode=None):
    """Replaces a file whole, once what it names is on the disk and checked. False if it was already the same."""
    digest = hashlib.sha256(content).hexdigest()
    folder, name = path.rsplit('/', 1)
    new, previous = f'{folder}/.{name}.new', f'{path}.prev'
    there = remote(host, f'sha256sum {path} 2>/dev/null || true', capture_output=True, text=True).stdout.split()
    if there and there[0] == digest:
        return False
    remote(host, f'mkdir -p {folder} && cat > {new}', input=content)
    arrived = remote(host, f'sha256sum {new}', capture_output=True, text=True).stdout.split()[0]
    if arrived != digest:
        remote(host, f'rm -f {new}')
        sys.exit(f'the copy of {path} on {host} differs: {arrived}, not {digest}')
    keeping = f'{{ ! test -e {path} || ln -f {path} {previous}; }} && ' if keep else ''
    chmod = f'chmod {mode} {new} && ' if mode else ''
    remote(host, f'{chmod}sync && {keeping}mv {new} {path} && sync')
    return True


def user_files(host):
    """Where the machine's user files are, as its SSH shell sees them: the folder the launcher serves as `files`."""
    for path in ['/disk/dross-m2/home', '/disk/home']:
        if subprocess.run(ssh_command(host, f'test -d {path}')).returncode == 0:
            return path
    sys.exit(f'{host}: no user files at /disk/dross-m2/home or /disk/home')


def ship_data(host, folder, directory):
    """Every file below `directory` into the user's `folder`, as the launcher grants it to the program (folder:NAME).
    Files already there and the same are left alone; nothing there is removed."""
    if not re.fullmatch(r'[A-Za-z0-9._-]{1,64}', folder) or folder in ('.', '..'):
        sys.exit(f'{folder}: one folder name of letters, digits, ".", "_" and "-"')
    source = Path(directory).expanduser().resolve()
    files = sorted(p for p in source.rglob('*') if p.is_file() and not any(part.startswith('.') for part in p.relative_to(source).parts))
    if not files:
        sys.exit(f'{source}: no files')
    root = f'{user_files(host)}/{folder}'
    changed = 0
    for path in files:
        changed += put(host, f'{root}/{path.relative_to(source).as_posix()}', path.read_bytes())
    print(f'{folder}: {changed} of {len(files)} files shipped to {root}.')


def built_service(name, machine):
    """A native service built for the machine's architecture, compacted as the image builders do."""
    triple = TRIPLES.get(machine)
    if not triple:
        sys.exit(f'no native target for {machine}')
    manifest, extra = SERVICES.get(name, (dross / 'Cargo.toml', ()))
    subprocess.run(['cargo', 'build', '--manifest-path', str(manifest), '--release', '--target', triple,
                    '--config', 'profile.release.debug=0', '-p', name, '--bin', name, *extra], cwd=dross, check=True)
    path = manifest.parent / 'target' / triple / 'release' / name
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


def service_starts(host, name):
    """init's start lines for the service in the kernel log, as (run, shipped). None: the log can't be read now."""
    try:
        log = remote(host, 'test -x /usr/bin/kmsg && /usr/bin/kmsg || cat /tmp/boot.log 2>/dev/null', capture_output=True,
                     text=True, timeout=20).stdout
    except (subprocess.CalledProcessError, subprocess.TimeoutExpired):
        return None
    return [(int(run), bool(shipped)) for run, shipped in re.findall(rf'service {re.escape(name)}: start (\d+)(, shipped)?', log)]


def restart_service(host, name, file):
    """Ships a new build of an init service and waits for init to stop the running one and start it."""
    machine = remote(host, 'uname -m', capture_output=True, text=True).stdout.strip()
    content = file.read_bytes() if file else built_service(name, machine)
    if content[:4] != b'\x7fELF':
        sys.exit(f'{name}: not an ELF')
    # init logs a service's later runs; the first may have scrolled out of the log, so take the highest run seen.
    before = max((run for run, _ in service_starts(host, name) or []), default=1)
    if not put(host, f'{SERVICE_DIR}/{name}', content, mode='755'):
        print(f'{name} on {host} is already this build; nothing to restart.')
        return
    print(f'{name} shipped, {len(content)} bytes; waiting for init to restart it.')
    # A driver that carries the link drops this session while it restarts: keep asking until it is back.
    deadline = time.monotonic() + 90
    while time.monotonic() < deadline:
        time.sleep(2)
        shipped = [run for run, new in service_starts(host, name) or [] if new and run > before]
        if shipped:
            print(f'{name} restarted: run {max(shipped)}.')
            return
    sys.exit(f'{name}: no restart seen in 90 s; check the kernel log on {host}')


def ship_launcher_for_apps(host):
    """A launcher leaves out what it can't read in the list of programs, and only one from since `files,network` can read
    that. Sends the new one along. It runs after a reboot, so until then those programs aren't listed."""
    lines = (desktop / 'oscar/apps.conf').read_text().splitlines()
    fields = [line.split() for line in lines if line.strip() and not line.startswith('#')]
    if not any(',' in words[4] for words in fields):
        return False
    return put(host, f'/oscar/bin/{protocol_version()}/oscar-launcher', built('oscar-launcher', *CORE['oscar-launcher']), keep=True)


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
        changed += put(host, f'/oscar/bin/{version}/{name}', built(name, build, directory), keep=True)
    changed += put(host, '/oscar/bin/gpud', (dross / 'target/linux/gpud').read_bytes(), keep=True)
    changed += put(host, '/usr/lib/libgpud-new.so', gpud_client(), keep=True)
    for font in FONTS:
        changed += put(host, f'/oscar/fonts/{font.name}', font.read_bytes())
    for name, path in DATA.items():
        changed += put(host, f'/oscar/data/{name}', path.read_bytes())
    changed += put(host, '/root/.oscar/webb3-key', KEY.read_bytes(), mode='600')
    changed += put(host, '/oscar/apps.conf', (desktop / 'oscar/apps.conf').read_bytes())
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


def ship_net_tools(host, arch):
    """curl, iperf3 and the network applets (nslookup, ping, ping6, traceroute) into /usr/bin, sftp-server where
    Dropbear runs it for scp and sftp, built by linux/nettools/build.py for the machine's architecture, and Mozilla's
    roots for curl if the root has none."""
    subprocess.run([sys.executable, dross / 'linux/nettools/build.py', '--arch', arch], check=True,
                   stdout=subprocess.DEVNULL)
    built_dir = dross / 'target/nettools'
    for name in ['curl', 'iperf3', 'netbox']:
        changed = put(host, f'/usr/bin/{name}', (built_dir / arch / 'bin' / name).read_bytes(), keep=True, mode='755')
        print(f'{name}: {"shipped" if changed else "already there"}')
    changed = put(host, '/usr/libexec/sftp-server', (built_dir / arch / 'bin/sftp-server').read_bytes(), keep=True,
                  mode='755')
    print(f'sftp-server: {"shipped" if changed else "already there"}')
    applets = ['nslookup', 'ping', 'ping6', 'traceroute']
    remote(host, 'cd /usr/bin && ' + ' && '.join(f'ln -sf netbox {a}' for a in applets))
    bundle = '/etc/ssl/certs/ca-certificates.crt'
    if remote(host, f'test -s {bundle} && echo yes || true', capture_output=True, text=True).stdout.strip() != 'yes':
        put(host, bundle, (built_dir / 'ca-certificates.crt').read_bytes(), mode='644')
        print(f'{bundle}: Mozilla roots from curl.se')
    print('in /usr/bin: curl, iperf3, ' + ', '.join(applets))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('program', nargs='?', choices=sorted({**CORE, **PROGRAMS}))
    parser.add_argument('--host', default=os.environ.get('OSCAR_HOST'))
    parser.add_argument('--key', type=Path, help="the private key for root there, if it isn't one ssh already offers "
                        "(a phone image's own: its phone-client file)")
    what = parser.add_mutually_exclusive_group()
    what.add_argument('--rollback', action='store_true', help='back to the version before')
    what.add_argument('--remove', action='store_true', help='back to the one built into the image, if any')
    what.add_argument('--apps', action='store_true', help='just the list of programs, which applies at once')
    what.add_argument('--system', metavar='MACHINE', help='all of the desktop, for this machine')
    what.add_argument('--tools', action='store_true', help="the Rust, C, Git and language server files the machine lacks, replacing nothing")
    what.add_argument('--net-tools', action='store_true',
                      help='curl, iperf3, nslookup, ping and traceroute into /usr/bin, and sftp-server for scp, for any architecture')
    what.add_argument('--restart', metavar='SERVICE', help='build a native service (a driver) for the machine, ship it '
                      'and wait for init to restart it with its device grants (DRIVER-RESTART.md)')
    parser.add_argument('--file', type=Path, help='with --restart: ship this native ELF instead of building one')
    what.add_argument('--data', nargs=2, metavar=('FOLDER', 'DIRECTORY'),
                      help="a program's data into its folder of the user's files: --data Quake ~/quake puts that "
                           "directory's id1/pak0.pak at Quake/id1/pak0.pak, beside what's already there")
    args = parser.parse_args()
    if not args.host:
        parser.error('set OSCAR_HOST or use --host')
    if args.key:
        ssh_options.extend(['-i', str(args.key.resolve()), '-o', 'IdentitiesOnly=yes'])
    if not (args.program or args.apps or args.system or args.tools or args.net_tools or args.restart or args.data):
        parser.error('name a program, or use --apps, --system, --tools, --net-tools, --restart or --data')
    # The same address may be the machine's Linux.
    running = remote(args.host, 'uname -r', capture_output=True, text=True).stdout
    if 'dross' not in running:
        sys.exit(f'{args.host} is running {running.strip()}, not dross')
    machine = remote(args.host, 'uname -m', capture_output=True, text=True).stdout.strip()
    if machine not in ARCHITECTURES:
        sys.exit(f'{args.host} is {machine}: no program table for it')
    use_architecture(ARCHITECTURES[machine])
    if args.program in UNBUILT and not (args.rollback or args.remove):
        sys.exit(f'{args.program} is not built for {ARCHITECTURES[machine]} yet: {UNBUILT[args.program]}')
    if (args.system or args.tools) and ARCHITECTURES[machine] != 'x86_64':
        sys.exit('--system and --tools ship the Mac Pro\'s desktop (its GPU server, boot lines and x86_64 tools); '
                 'ship programs to this machine one at a time')
    if args.net_tools:
        ship_net_tools(args.host, ARCHITECTURES[machine])
        return
    if args.system:
        ship_system(args.host, args.system)
        return
    if args.tools:
        ship_tools(args.host)
        return
    if args.restart:
        restart_service(args.host, args.restart, args.file)
        return
    if args.data:
        ship_data(args.host, *args.data)
        return
    if args.apps:
        reboot = ship_launcher_for_apps(args.host)
        put(args.host, '/oscar/apps.conf', (desktop / 'oscar/apps.conf').read_bytes())
        print('The list of programs is shipped. The launcher shows it when it next opens.')
        if reboot:
            print('A new launcher went with it, as the list needs one. Reboot to use it.')
        return
    folder = f'/oscar/bin/{protocol_version()}'
    path, previous = f'{folder}/{args.program}', f'{folder}/{args.program}.prev'
    after = ('Reboot to use it.' if args.program in CORE else
             'GPU programs opened from now on use it.' if args.program.startswith('vulkan-') else
             'Close it and open it again to use it.')
    if args.rollback:
        remote(args.host, f'test -e {previous} && mv {previous} {path} && sync')
        print(f'{args.program} rolled back. {after}')
    elif args.remove:
        remote(args.host, f'rm -f {path} {previous} && sync')
        print(f'{args.program} removed. {after}')
    else:
        content = built(args.program, *{**CORE, **PROGRAMS}[args.program])
        put(args.host, path, content, keep=True)
        print(f'{args.program} shipped, {len(content)} bytes. {after}')


if __name__ == '__main__':
    main()
