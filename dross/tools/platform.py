#!/usr/bin/env python3
"""Build, install and run any target from this checkout: `cargo xtask build|install|run|stop|status TARGET`.

  build TARGET [--source REV]   builds REV (default HEAD) on the builder with every input it needs; prints the image
  install TARGET                puts the last build on the machine, where the machine keeps an installed image
  run TARGET [--seconds N]      boots the last build under the machine's gpuq lease and waits until it is ready;
                                it stays up until `stop` or N seconds (default 12 hours)
  stop TARGET                   normal shutdown of what `run` started
  status [TARGET]               the last build and whether the target is running

platforms.toml lists the targets and what each needs. Builds and sessions are recorded in
~/.local/state/dross/platforms/TARGET/ on the machine that ran the command."""
import argparse
from datetime import datetime, timezone
import fcntl
import functools
import hashlib
import json
import os
from pathlib import Path
import re
import shlex
import shutil
import subprocess
import sys
import time
import tomllib

DROSS = Path(__file__).resolve().parents[1]
REPO = DROSS.parent
CONFIG = tomllib.loads((DROSS/'platforms.toml').read_text())
STATE = Path(os.environ.get('DROSS_PLATFORM_STATE') or Path.home()/'.local/state/dross/platforms')
TARGETS = CONFIG['targets']


def stamp():
    return datetime.now(timezone.utc).strftime('%Y%m%dT%H%M%SZ')


def say(text):
    print(f'{text}', flush=True)


def run(command, **kwargs):
    return subprocess.run([str(c) for c in command], check=True, **kwargs)


def save(path, value):
    path.parent.mkdir(parents=True, exist_ok=True)
    partial = path.with_name(path.name+'.partial')
    partial.write_text(json.dumps(value, indent=2)+'\n')
    partial.replace(path)


def reserve_vaio_authorization(name):
    """Durably consume the sole authorized write before an image is staged."""
    path = machine_state(name)/'cms-write-authorization.json'
    if path.exists():
        try:
            old = json.loads(path.read_text())
        except (OSError, ValueError):
            old = {}
        raise SystemExit(f'{name}: the one-time CMS write authorization was already consumed '
                         f'({old.get("consumed_utc", "unknown")}); it cannot be retried')
    value = {'authorization': VAIO_AUTHORIZATION, 'target': name, 'consumed_utc': stamp(),
             'status': 'reserved-before-install'}
    path.parent.mkdir(parents=True, exist_ok=True)
    flags = os.O_WRONLY | os.O_CREAT | os.O_EXCL
    try:
        descriptor = os.open(path, flags, 0o600)
    except FileExistsError:
        raise SystemExit(f'{name}: the one-time CMS write authorization is already reserved')
    with os.fdopen(descriptor, 'w') as out:
        out.write(json.dumps(value, indent=2)+'\n')
        out.flush()
        os.fsync(out.fileno())
    directory = os.open(path.parent, os.O_RDONLY)
    try:
        os.fsync(directory)
    finally:
        os.close(directory)
    return value


def update_vaio_authorization(name, expected, status, require=None, **values):
    """Advance the durable one-use receipt without ever creating or resetting it."""
    path = machine_state(name)/'cms-write-authorization.json'
    try:
        current = json.loads(path.read_text())
    except (OSError, ValueError) as error:
        raise SystemExit(f'{name}: the one-time CMS authorization receipt is missing or damaged') from error
    if (current.get('authorization') != VAIO_AUTHORIZATION or current.get('target') != name
            or current.get('status') != expected or not current.get('consumed_utc')):
        raise SystemExit(f'{name}: the one-time CMS authorization receipt is not in {expected!r} state')
    wrong = {key: (current.get(key), value) for key, value in (require or {}).items()
             if current.get(key) != value}
    if wrong:
        raise SystemExit(f'{name}: the one-time CMS authorization receipt does not match the staged trial: {wrong}')
    current.update(values, status=status)
    save(path, current)
    descriptor = os.open(path, os.O_RDONLY)
    try:
        os.fsync(descriptor)
    finally:
        os.close(descriptor)
    directory = os.open(path.parent, os.O_RDONLY)
    try:
        os.fsync(directory)
    finally:
        os.close(directory)
    return current


def target_config(name):
    if name not in TARGETS:
        raise SystemExit(f'unknown target {name}; targets: {", ".join(TARGETS)}')
    return TARGETS[name]


def machine_state(name):
    """State shared by aliases of one physical machine; builds remain per target."""
    return STATE/target_config(name).get('machine', name)


def machine_control(name):
    """Serialize mutating controller commands for aliases of one machine."""
    state = machine_state(name)
    state.mkdir(parents=True, exist_ok=True)
    lock = (state/'control.lock').open('a')
    try:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
    except BlockingIOError:
        lock.close()
        raise SystemExit(f'{name}: another install, run, or stop command controls this machine')
    return lock


def serialized_machine_control(function):
    """Hold one physical machine's controller lock for a mutating command."""
    @functools.wraps(function)
    def call(name, *args, **kwargs):
        lock = machine_control(name)
        try:
            return function(name, *args, **kwargs)
        finally:
            lock.close()
    return call


# Runs a shell command holding an exclusive lock on a file (argv: LOCK COMMAND), on any builder (macOS has no flock(1)).
TREE_LOCK = ('import fcntl, os, sys; lock = open(sys.argv[1], "a"); fcntl.flock(lock, fcntl.LOCK_EX); '
             'os.set_inheritable(lock.fileno(), True); os.execvp("bash", ["bash", "-c", sys.argv[2]])')


# ---- build: on this machine --------------------------------------------------------------------------------

def builder(name):
    """The [builders] table that builds target `name`."""
    which = target_config(name).get('builder', 'voyage')
    if which not in CONFIG['builders']:
        raise SystemExit(f'{name}: builder {which!r} is not in platforms.toml [builders]')
    return CONFIG['builders'][which]


def local(host):
    """Whether host is this machine, so its builds run here without SSH."""
    import socket
    return host in ('', 'localhost') or host.split('.')[0].lower() == socket.gethostname().split('.')[0].lower()


def builder_shell(b, command):
    """A shell line on the builder with its toolchain set up and nothing of this machine's build environment."""
    setup = f'. "{b["setup"]}"; ' if b.get('setup') else ''
    path = ':'.join(b.get('path', []))
    return (f'set -e; umask 022; {setup}export PATH="{path}:$PATH"; unset CARGO_TARGET_DIR RUSTUP_TOOLCHAIN LD_PRELOAD '
            f'LD_LIBRARY_PATH; exec {b.get("wrap", "")} {command}')


def on_builder(b, command):
    """argv running a shell command on builder b: here, or over SSH."""
    return ['bash', '-c', command] if local(b['host']) else ['ssh', b['host'], command]


def build(name, rev):
    target_config(name)
    sha = subprocess.check_output(['git', 'rev-parse', '--verify', rev+'^{commit}'], cwd=REPO, text=True).strip()
    dirty = subprocess.run(['git', 'diff', '--quiet', 'HEAD'], cwd=REPO).returncode != 0
    if dirty and rev == 'HEAD':
        say(f'note: uncommitted changes are not built; building commit {sha[:12]}')
    b = builder(name)
    host, root = b['host'], b['root']
    say(f'{name}: sending {sha[:12]} to {host}')
    run(on_builder(b, f'mkdir -p {root} && (test -d {root}/dross.git || git init -q --bare {root}/dross.git)'))
    mirror = f'{root}/dross.git' if local(host) else f'ssh://{host}{root}/dross.git'
    # Two builds of one commit at once push the same ref: the one that loses the ref's lock tries again.
    for attempt in range(3):
        pushed = subprocess.run(['git', 'push', '-q', '--force', mirror, f'{sha}:refs/builds/{sha}'], cwd=REPO)
        if pushed.returncode == 0:
            break
        time.sleep(2+3*attempt)
    else:
        raise SystemExit(f'{name}: could not push {sha[:12]} to {mirror}')
    # The builder runs this file from the commit being built, so a build is that commit's own procedure. One build at
    # a time in a tree, from its checkout to its image (targets sharing a tree with `tree` wait for each other).
    tree = target_config(name).get('tree', name)
    inner = (f'if [ ! -e trees/{tree}/.git ]; then git --git-dir=dross.git worktree add -q --detach trees/{tree} {sha}; fi && '
             f'python3 trees/{tree}/dross/tools/platform.py _checkout {name} {sha} && '
             f'python3 trees/{tree}/dross/tools/platform.py _build {name} {sha}')
    bootstrap = (f'cd {shlex.quote(root)} && mkdir -p trees && '
                 f'exec python3 -c {shlex.quote(TREE_LOCK)} trees/.{tree}.lock {shlex.quote(inner)}')
    say(f'{name}: building on {host} (log: {host}:{root}/builds/{name}/…/build.log)')
    child = subprocess.Popen(on_builder(b, builder_shell(b, 'bash -c '+shlex.quote(bootstrap))), stdout=subprocess.PIPE,
                             stdin=subprocess.DEVNULL, text=True)
    record_line = None
    for line in child.stdout:
        if line.startswith('BUILD '):
            record_line = line.strip()
        else:
            say(line.rstrip())
    if child.wait() or record_line is None:
        raise SystemExit(f'{name}: build failed on {host}')
    directory = record_line.split(' ', 1)[1]
    image = json.loads(subprocess.check_output(on_builder(b, f'cat {shlex.quote(directory)}/image.json')))
    record = {'target': name, 'source': sha, 'directory': f'{host}:{directory}', 'image': image,
              'built_utc': stamp()}
    save(STATE/name/'build.json', record)
    say(f'{name}: built {sha[:12]} at {host}:{directory}')
    return record


# ---- build: on the builder ---------------------------------------------------------------------------------

def checkout(name, sha):
    """Moves the target's persistent tree to the commit; target/ stays, so builds are incremental, and so does
    results/, where build steps keep their records (desktop/gpu/build-m2.py's Mesa records): logs are kept."""
    tree = DROSS.parent
    run(['git', 'checkout', '-q', '--detach', '--force', sha], cwd=tree)
    run(['git', 'clean', '-q', '-ffdx', '-e', 'target/', '-e', '**/target/', '-e', 'results/'], cwd=tree)


# The builder table of the build running here (build_here sets it).
BUILDER = None


# Builds and cached inputs kept per target or kind: the newest, and the one before it to compare with or go back to.
# Older ones are deleted after each build so the builder's disk doesn't fill; their logs are kept, in logs/.
KEEP = 2


def keep_logs(path, logs):
    """Moves path's logs (a build or cache directory, or a log beside one) into logs/, named after it."""
    logs.mkdir(exist_ok=True)
    if path.is_file():
        path.replace(logs/path.name)
        return
    for log in path.rglob('*.log'):
        if log.is_file():
            target = logs/f'{path.name}--{"--".join(log.relative_to(path).parts)}'
            log.replace(target)


def prune(directory, keep):
    """Deletes all but the `keep` newest entries of directory (builds, or a cached input's keys) and any
    unfinished ones, keeping their logs in directory/logs."""
    if not directory.is_dir():
        return
    logs = directory/'logs'
    entries = [e for e in directory.iterdir() if e.is_dir() and not e.is_symlink() and e.name != 'logs']
    finished = sorted((e for e in entries if not e.name.endswith('.partial')), key=lambda e: e.stat().st_mtime,
                      reverse=True)
    for old in finished[keep:] + [e for e in entries if e.name.endswith('.partial') and not alive_partial(e)]:
        keep_logs(old, logs)
        side = directory/f'{old.name}.inputs.log'
        if side.exists():
            keep_logs(side, logs)
        shutil.rmtree(old, ignore_errors=True)


def alive_partial(entry):
    """Whether an unfinished cache entry (KEY.PID.partial) belongs to a build still running."""
    try:
        os.kill(int(entry.name.split('.')[-2]), 0)
        return True
    except (ValueError, ProcessLookupError, IndexError):
        return False
    except PermissionError:
        return True


def cached(kind, key, make):
    """A directory under cache/KIND/KEY, made once by make(directory)."""
    root = Path(BUILDER['root'])/'cache'/kind
    done = root/key
    if done.is_dir():
        return done
    # Builds of two targets may want the same input at once (x86-vm's and indite's browser): one makes it, the other
    # waits for it.
    root.mkdir(parents=True, exist_ok=True)
    lock = (root/f'{key}.lock').open('w')
    fcntl.flock(lock, fcntl.LOCK_EX)
    if done.is_dir():
        return done
    work = root/f'{key}.{os.getpid()}.partial'
    shutil.rmtree(work, ignore_errors=True)
    work.mkdir(parents=True)
    make(work)
    work.replace(done)
    prune(root, KEEP)
    return done


def tree_key(sha, *paths):
    """The git tree IDs of the paths at sha: a key that changes exactly when their sources do."""
    ids = [subprocess.check_output(['git', 'rev-parse', f'{sha}:dross/{p}'], cwd=REPO, text=True).strip()
           for p in paths]
    import hashlib
    return hashlib.sha256(' '.join(ids).encode()).hexdigest()[:20]


def step(log, command, env=None):
    line = ' '.join(shlex.quote(str(c)) for c in command)
    print(f'  $ {line}', flush=True)
    with log.open('a') as out:
        out.write(f'\n$ {line}\n')
        out.flush()
        result = subprocess.run([str(c) for c in command], cwd=DROSS, env=env, stdout=out, stderr=subprocess.STDOUT,
                                stdin=subprocess.DEVNULL)
    if result.returncode:
        raise SystemExit(f'failed ({result.returncode}): {line}\n  log: {log}')


def browser(arch, sha, log, env):
    """The Servo browser for arch, built from this tree: C runtime, Mesa, its Zink GL provider, then Servo."""
    key = tree_key(sha, 'desktop/browser', 'toolchain')

    def make(out):
        runtime = DROSS/f'toolchain/target/build/{arch}-unknown-dross/release/libdross_c_runtime.a'
        step(log, ['python3', 'toolchain/build.py', '--arch', arch, 'toolchain/c-runtime/Cargo.toml'], env)
        mesa = REPO/f'target/{arch}/mesa-integration'
        step(log, ['python3', 'toolchain/mesa/build-asahi.py', '--arch', arch, '--build-root', mesa,
                   '--runtime-archive', runtime, '--out', out/'mesa', '--jobs', BUILDER['jobs']], env)
        zink = REPO/'target/native-zink'
        step(log, ['python3', 'toolchain/mesa/zink/build.py', '--arch', arch, '--mesa-root', mesa,
                   '--mesa-record', out/'mesa/build.json', '--build-root', zink, '--out', out/'zink',
                   '--jobs', BUILDER['jobs']], env)
        # The browser takes its provider only from inside the tree it builds in.
        record = REPO/f'target/browser-provider/{arch}/zink-build.json'
        record.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(out/'zink/build.json', record)
        provider = dict(env, DROSS_HONEYKRISP_ROOT=str(zink), DROSS_HONEYKRISP_RECORD=str(record))
        step(log, ['python3', 'desktop/browser/tools/build.py', '--arch', arch, '--bin', 'oscar-browser-window',
                   '--out', out/'browser'], provider)
        shutil.copy2(DROSS/f'desktop/browser/target/{arch}/oscar-browser-window', out/'oscar-browser-window')

    return cached(f'browser-{arch}', key, make)/'oscar-browser-window'


def declared_input(kind):
    """An input no step builds, assembled from the input store by the hashes platforms.toml pins."""
    sys.path.insert(0, str(DROSS/'tools'))
    import pinned
    if kind not in CONFIG['inputs']:
        raise SystemExit(f'no declared input {kind!r} in platforms.toml; inputs: {", ".join(CONFIG["inputs"])}')
    files = CONFIG['inputs'][kind]['files']
    import hashlib
    key = hashlib.sha256(json.dumps(files, sort_keys=True).encode()).hexdigest()[:20]

    def make(out):
        for path, sha256 in files.items():
            mirror = BUILDER.get('input_mirror')
            if not pinned.stored(sha256).exists() and mirror:
                # The builder's store lacks it: copy it from the store input_mirror names, by hash, and check it.
                pinned.stored(sha256).parent.mkdir(parents=True, exist_ok=True)
                partial = pinned.stored(sha256).with_name(f'{sha256}.{os.getpid()}.partial')
                copied = subprocess.run(['scp', '-q', '-p', f'{mirror}/sha256/{sha256}', partial])
                if copied.returncode == 0 and pinned.file_sha256(partial) == sha256:
                    partial.replace(pinned.stored(sha256))
                partial.unlink(missing_ok=True)
            if not pinned.stored(sha256).exists():
                raise SystemExit(f'input {kind}: {path} (SHA-256 {sha256}) is not in the input store '
                                 f'{pinned.store()}; add it with python3 tools/pinned.py add FILE')
            pinned.fetch(None, sha256, out/path)
            # A key the store keeps private stays private.
            (out/path).chmod(pinned.stored(sha256).stat().st_mode & 0o777)

    return cached(kind, key, make)


def expand(text):
    """text with each {inputs.KIND} replaced by the directory holding that declared input (platforms.toml)."""
    import re
    return re.sub(r'\{inputs\.([A-Za-z0-9_-]+)\}', lambda m: str(declared_input(m.group(1))), text)


def disk_tools(arch, sha, log, env):
    """Six's pinned developer tools for arch (rv64/fetch_tools.py), packed for the data disk's /disk/tools."""
    if arch != 'riscv64':
        raise SystemExit(f'disk tools for {arch}: only riscv64 is packed for the data disk (rv64/fetch_tools.py)')
    key = tree_key(sha, 'rv64/tools-riscv64.lock', 'rv64/fetch_tools.py')
    downloads = Path(BUILDER['root'])/'cache/six-tools-downloads'

    def make(out):
        step(log, ['python3', 'rv64/fetch_tools.py', '--out', out, '--cache', downloads], env)

    return cached('disk-tools-riscv64', key, make)


def build_here(name, sha):
    global BUILDER
    t = target_config(name)
    b = BUILDER = builder(name)
    out = Path(b['root'])/'builds'/name/f'{sha[:12]}-{stamp()}'
    out.parent.mkdir(parents=True, exist_ok=True)
    lock = (out.parent/'.lock').open('w')
    fcntl.flock(lock, fcntl.LOCK_EX)
    jobs = str(b['jobs'])
    os.environ['DROSS_INPUT_STORE'] = b['input_store']
    env = {k: v for k, v in os.environ.items() if k not in ('CARGO_TARGET_DIR', 'RUSTUP_TOOLCHAIN')}
    env.update(CARGO_BUILD_JOBS=jobs, CMAKE_BUILD_PARALLEL_LEVEL=jobs, GOMAXPROCS=jobs, MAKEFLAGS='-j'+jobs,
               DROSS_SOURCE_SHA=sha, DROSS_BUILD_SHA=sha, DROSS_INPUT_STORE=b['input_store'],
               **{k: expand(v) for k, v in t.get('env', {}).items()})
    log = out.parent/f'{out.name}.inputs.log'
    command = ['cargo', 'xtask', 'image', t['image'], '--source', sha, '--out', out]
    if t.get('browser'):
        command += ['--browser', browser(t['browser'], sha, log, env)]
    if t.get('quake'):
        command += ['--quake-data', declared_input('quake')/'id1']
    rest = [expand(a) for a in t.get('args', [])]
    if rest:
        command += ['--', *rest]
    step(log, command, env)
    if t.get('ssh_key'):
        key = out/'ssh-client'
        shutil.copyfile(DROSS/t['ssh_key'], key)
        key.chmod(0o600)
    if t.get('disk_tools'):
        tools = disk_tools(t['disk_tools'], sha, log, env)
        manifest = json.loads((tools/'manifest.json').read_text())
        save(out/'disk-tools.json', {'archive': str(tools/'tools.tar'), 'sha256': manifest['archive']['sha256'],
                                     'bytes': manifest['archive']['bytes'], 'files': len(manifest['files'])})
    latest = out.parent/'latest'
    latest.unlink(missing_ok=True)
    latest.symlink_to(out.name)
    prune(out.parent, KEEP)
    print(f'BUILD {out}', flush=True)


# ---- install and run ---------------------------------------------------------------------------------------

def last_build(name):
    path = STATE/name/'build.json'
    if not path.exists():
        raise SystemExit(f'{name}: nothing built yet; run: cargo xtask build {name}')
    return json.loads(path.read_text())


# How each run method's session reports: its directory's READY and result files, relative to the session directory.
SESSION_FILES = {'five-desktop': ('run/READY.json', 'run/result.json'), 'hallow-ram': ('READY.json', 'result.json'),
                 'indite-installed': ('run/READY.json', 'run/result.json'), 'deck-sd': ('READY.json', 'result.json'),
                 'hoki-fastboot': ('ready.json', 'result.json')}
HALLOW = DROSS/'aarch64/apple'
STABILITY = DROSS/'stability'


def hallow_tools(chainloading=False):
    """Hallow's controller tools in this checkout's target/: the pinned m1n1 (built here), its proxy client's venv and
    J413's device tree (aarch64/apple/host-setup.py), in apple-m2; with chainloading, the m1n1 that loads DROSSBOOT's
    boot image as stage 1 does, in apple-m2-chain. Made again whenever their sources change."""
    import hashlib
    sources = sorted([HALLOW/'host-setup.py', HALLOW/'j413-input.dtsi', *HALLOW.glob('m1n1_*.py')])
    key = hashlib.sha256(b''.join(path.name.encode()+b'\0'+path.read_bytes() for path in sources)).hexdigest()
    tools = DROSS/('target/apple-m2-chain' if chainloading else 'target/apple-m2')
    mark = tools/'platform-tools.key'
    if (tools/'host-tools.json').exists() and mark.exists() and mark.read_text().strip() == key:
        return tools
    say(f'hallow: setting up the controller tools in {tools} (aarch64/apple/host-setup.py)')
    run([sys.executable, HALLOW/'host-setup.py', '--out', tools, *(['--chainloading'] if chainloading else [])],
        cwd=HALLOW)
    mark.write_text(key+'\n')
    return tools


def dry_run(name, command, seconds=43200):
    """`install|run TARGET --dry-run` for the installed x86 targets: every check that needs neither the machine nor
    its lease. The build is on its builder with the hash recorded; the Deck's boot target reproduces the boot.return its
    image carries, names the card's ESP and makes a session config deck_boot_target.py accepts; the programs install
    would send to SteamOS compile. Prints what the command would then run."""
    t = target_config(name)
    if t['install'] == 'vaio-xp' and command == 'install':
        install_vaio(name, last_build(name), dry=True)
        return
    if t['install'] == 'vaio-dross' and command == 'install':
        install_vaio_dross(name, last_build(name), dry=True)
        return
    if t['install'] not in ('indite-grub', 'deck-sd'):
        raise SystemExit(f'{name}: --dry-run is for the targets that install an image (indite, deck, and install vaio)')
    sys.path.insert(0, str(STABILITY))
    import run_manifest
    built = last_build(name)
    image = built['image']['artifacts']['DROSS.EFI']
    found = run_manifest.artifact_info(built['directory']+'/DROSS.EFI')
    if found['sha256'] != image['sha256'] or found['size'] != image['bytes']:
        raise SystemExit(f'{name}: {found["path"]} is not the image the build recorded')
    say(f'{name}: build {built["source"][:12]}: {found["path"]} ({found["size"]} bytes, SHA-256 {found["sha256"][:16]}…)')
    if name == 'deck':
        import deck_boot_target, deck_install
        boot = controller_input(name, 'deck-boot-target', 'boot-target.json')
        if boot['policy_sha256'] != CONFIG['inputs']['deck-boot-target']['files']['boot.return']:
            raise SystemExit('deck: boot-target.json is not the boot target of the boot.return the image carries')
        config = dict(boot, native_source_commit=built['source'], installed_efi_sha256=image['sha256'])
        deck_boot_target.validate_config(config)
        for body, writable in ((deck_install.BACKUP, False), (deck_install.REPLACE, True)):
            compile('NEW_SIZE=0\nNEW_SHA=""\nOLD_SHA=None\n'+deck_install.program(boot, body, writable), 'remote', 'exec')
        say(f'deck: boot target {boot["token"]}: Dross entry {boot["dross_entry"]} (made only for a session), return to '
            f'{boot["steamos_entry"]}; the image goes to the card\'s ESP at {deck_boot_target.media_target(boot)}')
    if command == 'install':
        say(f'{name}: would take gpuq --on {name}, then run inside it: {sys.executable} {Path(__file__).resolve()} '
            f'_install {name} {STATE/name/"installs"/"STAMP"}')
    else:
        installed = installed_record(name) or {}
        if installed.get('source') != built['source']:
            say(f'{name}: the last build is not installed yet; run would refuse until: cargo xtask install {name}')
            installed = {'receipt': str(STATE/name/'installs/STAMP/receipt.json'),
                         'config': str(STATE/name/'installs/STAMP/boot-config.json')}
        out = session_dir(name)/'STAMP'
        say(f'{name}: would run, detached: {shlex.join(map(str, run_command(name, t, installed, seconds, out)))}')
        say(f'{name}: and wait for {out/SESSION_FILES[t["run"]][0]}; stop touches {out}/STOP')


@serialized_machine_control
def install(name):
    t = target_config(name)
    built = last_build(name)
    if t['install'] == 'none':
        what = 'the VM boots the build itself' if t['run'] == 'vm' else 'boots its image into RAM each time'
        say(f'{name}: {what}; nothing to install. Start it with: cargo xtask run {name}')
        return
    if t['install'] == 'disk-tools':
        install_disk_tools(name, built)
        return
    if t['install'] == 'hallow-drossboot':
        if active_session(name):
            raise SystemExit(f'{name} is running a session; cargo xtask stop {name} first')
        python = hallow_tools()/'venv/bin/python'
        hallow_tools(chainloading=True)
        out = STATE/name/'installs'/stamp()
        out.parent.mkdir(parents=True, exist_ok=True)
        say(f'{name}: installing {built["source"][:12]} on DROSSBOOT ({out})')
        run([python, HALLOW/'platform_session.py', 'install', '--build', built['directory'],
             '--source', built['source'], '--out', out], cwd=HALLOW)
        save(STATE/name/'installed.json', {'source': built['source'], 'out': str(out), 'installed_utc': stamp()})
        return
    if t['install'] in ('indite-grub', 'deck-sd'):
        if active_session(name):
            raise SystemExit(f'{name} is running a session; cargo xtask stop {name} first')
        image = built['image']['artifacts']['DROSS.EFI']
        installed = installed_record(name)
        if installed and installed.get('image_sha256') == image['sha256']:
            say(f'{name}: {built["source"][:12]} is already installed')
            return
        leased_install(name, built)
        return
    if t['install'] == 'vaio-xp':
        install_vaio(name, built)
        return
    if t['install'] == 'vaio-dross':
        install_vaio_dross(name, built)
        return
    if t['install'] == 'vaio-q800-probe':
        if active_session(name):
            raise SystemExit(f'{name}: a VAIO session is already active; cargo xtask stop {name} first')
        module = q800_probe()
        try:
            record = module.install(built, STATE/name, log=lambda line: say(f'{name}: {line}'))
        except module.ProbeError as error:
            raise SystemExit(f'{name}: {error}')
        say(f'{name}: staged {built["source"][:12]} runtime {record["bytes"]} bytes '
            f'(runtime {record["runtime_revision"][:12]}) at {record["slot"]}; '
            'only D:/dross/kit.kernel and grubenv were written; firmware, i586 slots and '
            'D:/dross/quadra-dross.hda untouched; back at netboot')
        return
    raise SystemExit(f'{name}: install method {t["install"]!r} is not implemented')


# ---- the Sony VAIO: beside Windows XP, reached over the direct cable (vaio/xp.py) ------------------------------
# The VAIO has no gpuq lease and nobody need be at it: `install` puts the build on C: through XP's telnet; `run` sets up
# one run in GRUB's menu (vaio/xp.py start: dross_once, and XP's restart switched off and on by the clock's alarm
# through DrossRestart, as a warm restart after USB stops at "0211: Keyboard error"), answers the cable's DHCP from
# here (vaio/cable_dhcp.py) and waits for Dross on SSH with the build's own key; `stop` sends a shell's reboot over
# SSH (the kernel's restart=cycle: off, the clock's alarm, GRUB, XP) and waits for XP on the cable again.

VAIO = DROSS/'vaio'
# What `install` puts on C: from the build: the kernel and bundle, and GRUB's loader for XP's boot menu; and the data
# disk, which xp.py puts only where there is none yet (it holds the user's files from the first session on).
VAIO_FILES = ('kernel', 'desktop.bundle', 'g2ldr', 'g2ldr.mbr')
VAIO_DATA = 'data.img'
# Seconds for Dross to answer on SSH after XP has gone down: its BIOS and GRUB take about 40, the desktop's start on
# the TM5800 about 3 minutes; and for XP to be back after the reboot (switched off, 10 s, the BIOS, XP: about 2).
VAIO_START_LIMIT = 900
VAIO_BACK_LIMIT = 600
VAIO_END = ("At the VAIO: choose Restart in the launcher's power menu (a press of the power button opens it too, or type "
            "reboot in the Terminal): it switches off, the clock's alarm switches it on again 10 s later, and GRUB "
            "starts XP. If the keyboard and stick don't answer, hold the power button for 4 s, then press it again.")


def vaio_ssh(session, *command, timeout=10):
    """ssh to the session's Dross as root with the build's client key (the image's root authorized_keys)."""
    out = Path(session['out'])
    return ['ssh', '-i', session['ssh_key'], '-o', 'BatchMode=yes', '-o', f'ConnectTimeout={timeout}',
            '-o', 'StrictHostKeyChecking=no', '-o', f'UserKnownHostsFile={out}/known_hosts', f'root@{session["address"]}',
            *command]


def vaio_answers(session):
    """Whether Dross answers on SSH and runs a command."""
    try:
        return subprocess.run(vaio_ssh(session, 'true'), stdin=subprocess.DEVNULL, capture_output=True,
                              timeout=30).returncode == 0
    except subprocess.TimeoutExpired:
        return False


def xp_answers(timeout=3, refused=True):
    """Whether Windows XP is up on the cable: its TCP stack answers on telnet's port, with the service started (a
    connection) or not (refused). Dross answers on SSH's port at the same address, never on telnet's. `refused=False`:
    only a connection counts, as XP's stack refuses telnet's port through a long shutdown too (2026-12-12: 75 s of
    "Windows is shutting down" after a USB device XP has no driver for was plugged in, while the run waited)."""
    import socket
    sys.path.insert(0, str(VAIO))
    import xp
    try:
        with socket.create_connection((xp.HOST, 23), timeout=timeout):
            return True
    except ConnectionRefusedError:
        return refused
    except OSError:
        return False


def install_vaio(name, built, dry=False):
    """vaio/xp.py install with the last build: the kernel, bundle and GRUB's loader onto C:, Dross in XP's boot menu,
    and the data disk if C: has none. `dry`: everything up to the cable (the build's files fetched and checked against
    its record), then says what it would run."""
    artifacts = built['image']['artifacts']
    missing = [f for f in (*VAIO_FILES, VAIO_DATA) if f not in artifacts]
    if missing:
        raise SystemExit(f'{name}: the build of {built["source"][:12]} has no {" or ".join(missing)}. XP\'s boot menu '
                         'starts GRUB from C:\\g2ldr.mbr and C:\\g2ldr, which i586/build-graph.py makes with '
                         'i586/grub.py; this build is from before it did. Build again: cargo xtask build vaio. Nothing on '
                         'the VAIO was changed.')
    if active_session(name):
        raise SystemExit(f'{name} is running Dross; cargo xtask stop {name} first (XP installs it)')
    out = STATE/name/'installs'/stamp()
    out.mkdir(parents=True)
    host, directory = built['directory'].split(':', 1)
    sys.path.insert(0, str(DROSS/'tools'))
    import pinned
    for file in (*VAIO_FILES, VAIO_DATA):
        source = f'{directory}/{file}' if local(host) else f'{host}:{directory}/{file}'
        run(['cp' if local(host) else 'scp', *([] if local(host) else ['-q']), source, out/file])
        if pinned.file_sha256(out/file) != artifacts[file]['sha256']:
            raise SystemExit(f'{name}: {file} from {host} is not what the build recorded; nothing was installed')
    command = [sys.executable, VAIO/'xp.py', 'install', *(out/f for f in VAIO_FILES), '--data', out/VAIO_DATA]
    if dry:
        say(f'{name}: build {built["source"][:12]}: {", ".join((*VAIO_FILES, VAIO_DATA))} fetched to {out} and checked '
            f'against its record')
        say(f'{name}: would run, over the cable to XP at the VAIO: {shlex.join(map(str, command))}')
        return
    say(f'{name}: installing {built["source"][:12]} on C: through XP over the cable ({out})')
    run(command)
    save(STATE/name/'installed.json', {'source': built['source'], 'out': str(out), 'installed_utc': stamp(),
                                        'bundle_sha256': artifacts['desktop.bundle']['sha256']})
    say(f'{name}: installed {built["source"][:12]}; Dross is in XP\'s boot menu. Start it with: cargo xtask run {name}')


def run_vaio(name, built, seconds):
    """One session of the installed build with nobody at the VAIO; returns once Dross answers on SSH. SECONDS is
    recorded only: nothing ends a session on the VAIO but `stop` (the chipset's watchdog is a warm restart)."""
    installed = installed_record(name)
    if not installed or installed.get('source') != built['source']:
        raise SystemExit(f'{name}: the last build ({built["source"][:12]}) is not installed; run: cargo xtask install {name}')
    sys.path.insert(0, str(VAIO))
    import cable_dhcp
    import xp
    if not xp.RESTART_DRIVER_BUILT.is_file():
        run(['sh', VAIO/'xp-restart/build.sh'])
    out = session_dir(name)/stamp()
    out.mkdir(parents=True)
    host, path = built['directory'].split(':', 1)
    key = out/'ssh-client'
    key.write_bytes(Path(path, 'ssh-client').read_bytes() if local(host) else
                    subprocess.check_output(['ssh', host, f'cat {shlex.quote(path)}/ssh-client']))
    key.chmod(0o600)
    session = {'out': str(out), 'source': built['source'], 'started_utc': stamp(), 'seconds': seconds, 'run': 'vaio-xp',
               'address': xp.HOST, 'ssh_key': str(key)}
    say(f'{name}: one run of {built["source"][:12]} in GRUB\'s menu, and XP restarting for it ({out})')
    conn = xp.connect(xp.HOST)
    try:
        # GRUB's run loads C:\\dross\\kernel and bundle: refuse if they aren't the installed build's (a kit or an
        # older xp.py's `boot` may have put others there).
        artifacts = built['image']['artifacts']
        for remote, file in ((xp.FILES['kernel'], 'kernel'), (xp.FILES['bundle'], 'desktop.bundle')):
            want = artifacts.get(file, {}).get('bytes')
            got = xp.size(conn, remote)
            if want is not None and got != want:
                raise SystemExit(f'{name}: {remote} has {got} bytes, not the {want} of {built["source"][:12]}\'s '
                                 f'{file}: something else was put there since the install. Run: cargo xtask install {name}')
        adapter = xp.adapter_mac(conn.run('ipconfig /all')[0])
        session['adapter'] = adapter
        started = xp.start(conn, None, None, watchdog_minutes=0)
    finally:
        conn.close()
    save(STATE/name/'session.json', session)
    say(f'{name}: XP is down; answering DHCP on the cable ({cable_dhcp.INTERFACE}) and waiting up to '
        f'{VAIO_START_LIMIT // 60} minutes for Dross on SSH at {xp.HOST}')
    lines = []
    if not adapter:
        say(f'{name}: XP has no adapter at {xp.HOST}; answering DHCP from any client on {cable_dhcp.INTERFACE}')
    with cable_dhcp.Server(log=lambda line: (lines.append(line), say(f'{name}: {line}')),
                           clients={adapter} if adapter else None) as dhcp:
        while not vaio_answers(session):
            if dhcp.error:
                raise SystemExit(f'{name}: cannot answer DHCP on {cable_dhcp.INTERFACE} ({dhcp.error}); Dross has no '
                                 f'address. End it with: cargo xtask stop {name}')
            if xp_answers(refused=False):
                save(out/'result.json', {'phase': 'finished', 'error': 'XP came back instead', 'dhcp': lines})
                (STATE/name/'session.json').unlink(missing_ok=True)
                raise SystemExit(f'{name}: XP answers on the cable again and Dross never did: GRUB did not take the run, '
                                 'or Dross ended (restart=cycle) before its SSH server started')
            if time.monotonic()-started > VAIO_START_LIMIT:
                (out/'dhcp.log').write_text(''.join(line+'\n' for line in lines))
                raise SystemExit(f'{name}: Dross has not answered on SSH {VAIO_START_LIMIT // 60} minutes after XP went '
                                 f'down ({"no DHCP request seen" if not lines else "DHCP: "+lines[-1]}). The session '
                                 f'stays recorded; see the VAIO, then: cargo xtask stop {name}')
            time.sleep(5)
    (out/'dhcp.log').write_text(''.join(line+'\n' for line in lines))
    session['ready_seconds'] = round(time.monotonic()-started)
    save(STATE/name/'session.json', session)
    say(f'{name}: ready, running {built["source"][:12]}, {session["ready_seconds"]} s after XP went down. '
        f'ssh: {shlex.join(vaio_ssh(session))}. End it with: cargo xtask stop {name}')


def stop_vaio(name, session):
    """A shell's reboot over SSH, as a user would (powerd ends the session; restart=cycle switches the machine off
    and the clock's alarm on), then waits for XP on the cable: GRUB's one run is spent, so XP starts."""
    sys.path.insert(0, str(VAIO))
    import xp
    out = Path(session['out'])
    sent, started = None, time.monotonic()
    if session.get('address') and session.get('ssh_key'):
        command = vaio_ssh(session, 'reboot')
        try:
            result = subprocess.run(command, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=30)
            sent, said = result.returncode == 0, result.stdout+result.stderr+f'exit {result.returncode}'
        except subprocess.TimeoutExpired:
            sent, said = False, 'no end in 30 s'
        # Seen on the machine (desktop-1): the session ends and the machine switches off within seconds, before
        # Dropbear has closed the connection, which then waits for nothing. Dross gone from SSH is the reboot taken.
        if not sent and not vaio_answers(session):
            sent, said = True, said+'; Dross no longer answers on SSH: the reboot was taken'
        (out/'end-request.log').write_text(shlex.join(command)+'\n'+said+'\n')
    if sent:
        say(f'{name}: reboot sent over SSH; waiting up to {VAIO_BACK_LIMIT // 60} minutes for XP on the cable')
    else:
        say(f'{name}: Dross did not take a reboot over SSH. {VAIO_END}')
    try:
        took, away = xp.back(started, VAIO_BACK_LIMIT)
        back, error = True, None
    except RuntimeError as e:
        took, away, back, error = None, None, False, str(e)
    save(out/'result.json', {'phase': 'finished', 'reboot_sent': sent, 'xp_answered': back, 'grub_took_run': took,
                             'xp_away_seconds': away and round(away), 'error': error, 'finished_utc': stamp()})
    (STATE/name/'session.json').unlink(missing_ok=True)
    if back:
        say(f'{name}: stopped; XP is back on the cable {away:.0f} s after the reboot')
    else:
        raise SystemExit(f'{name}: {error}. The session is recorded as ended.')


# ---- the Sony VAIO with Dross at home on D: (vaio/xp.py resident) -------------------------------------------
# Dross is the machine's own system: XP's boot menu starts GRUB, which starts the image boot-slots chose from
# D:\\dross\\boot.img, and Dross answers SSH on the cable at its fixed address (vaio.toml). `install` stages the
# build's boot.bin over SSH and boot-update installs it as a trial (desktop/tools/ship_boot.py); `run` restarts the
# machine into it and is ready once the trial has booted OK and boot-update has confirmed it. A trial that never boots
# OK is restarted by the chipset's watchdog and GRUB starts the previous image, which boot-update puts back: `run` says
# so, with the trial's kernel log. `stop` restarts into the installed build. boot-update reports the slots at every
# start (.dross-boot/slots); `install`, `run` and `stop` read that, never what's on C:. XP is needed only for the
# one-time `xp.py resident` and for kits (vaio/xp.py boot, which go to C:\\dross\\kit.kernel and kit.bundle and never touch D:).

VAIO_ADDRESS = '192.168.77.2'
# What `install` takes from the build: the image for the slots, and GRUB's loader for `xp.py resident`'s first time.
VAIO_DROSS_FILES = ('boot.bin', 'g2ldr', 'g2ldr.mbr', 'disk-programs.tar')
# The image's disk programs on the data disk (i586/build-graph.py's disk_programs): files by SHA-256 in the store, a list
# per image, and beside it the boot.bin SHA-256s of the images that use it (boot-images), which say which lists to keep.
VAIO_DISK_STORE, VAIO_DISK_IMAGES = 'oscar/store', 'oscar/images'
# Where the data disk's first contents had the disk programs before images listed their own (the launcher's bin/VERSION).
VAIO_DISK_OLD = 'oscar/bin/3'
# Room an install leaves on the data disk beyond what it writes, for the file system's own writes and the user's.
VAIO_DISK_SPARE = 16 << 20
# On the C1MSX an update can still be copying the staged image after ten minutes on PIO
# (results/vaio-c1msx-takeover-20261212/restore-progress.log). A timeout is not a refusal.
VAIO_INSTALL_WAIT = 1800
# How long install reads the slots' report for the trial boot-update says it installed.
VAIO_REPORT_WAIT = 120
# boot-update's wait for booted OK (BOOTED_WAIT_SECONDS), and a minute for the report after it.
VAIO_CONFIRM_LIMIT = 210
# GRUB arms the watchdog for a trial's start (xp.TRIAL_WATCHDOG_SECONDS), then the machine's restart and the previous
# image's start.
VAIO_TRIAL_LIMIT = 300 + VAIO_START_LIMIT
VAIO_GUARDIAN_REPORT = re.compile(r'transmeta-flash-rollback-guard-([0-9a-f]{32})\.txt')
VAIO_WRITER_REPORT = re.compile(r'transmeta-flash-first-write-gate-([0-9a-f]{32})\.txt')
VAIO_AUTHORIZATION = 'normal-0c-f1af4663df84cb1a746b6d7df0946dddad3c6571e79a59d726e05632eb2c7d8d-once'
VAIO_POWER_SAMPLE = re.compile(
    r'powerd: ACPI sample Snapshot \{ valid: (?P<valid>\d+), flags: (?P<flags>\d+), '
    r'started_ns: (?P<started>\d+), finished_ns: (?P<finished>\d+), generation: (?P<generation>\d+), '
    r'capacity_percent: (?P<capacity>\d+), voltage_mv: (?P<voltage>\d+), current_ma: -?\d+, '
    r'temperature_mc: -?\d+, full_charge_mah: \d+, design_charge_mah: \d+ \}')
VAIO_POWER_MAX_AGE_NS = 75_000_000_000
VAIO_POWER_MIN_CAPACITY = 50


def vaio_staging():
    sys.path.insert(0, str(DROSS/'desktop/tools'))
    import ship_boot
    return ship_boot.staging('vaio')


def vaio_keys(name):
    """The client keys that may reach the VAIO's Dross, newest first: each install keeps its build's (the image
    authorizes its builder tree's key), and the running build may be an older one's."""
    return sorted((machine_state(name)/'keys').glob('*.key'), key=lambda path: path.stat().st_mtime, reverse=True)


def keep_vaio_key(name, data):
    import hashlib
    keys = machine_state(name)/'keys'
    keys.mkdir(parents=True, exist_ok=True)
    path = keys/(hashlib.sha256(data).hexdigest()[:16]+'.key')
    if not path.exists():
        path.write_bytes(data)
        path.chmod(0o600)
    os.utime(path)
    return path


def dross_ssh(name, *command, timeout=10):
    """ssh to the VAIO's Dross as root, offering every kept key."""
    return ['ssh', *[option for key in vaio_keys(name) for option in ('-i', str(key))], '-o', 'IdentitiesOnly=yes',
            '-o', 'BatchMode=yes', '-o', f'ConnectTimeout={timeout}', '-o', 'StrictHostKeyChecking=no', '-o',
            'UserKnownHostsFile=/dev/null', '-o', 'LogLevel=ERROR', f'root@{VAIO_ADDRESS}', *command]


def dross_command(name, command, timeout=60):
    """(exit status, output) of a shell line on the VAIO's Dross, or None if it doesn't answer on SSH."""
    try:
        result = subprocess.run(dross_ssh(name, command), stdin=subprocess.DEVNULL, capture_output=True, text=True,
                                timeout=timeout)
    except subprocess.TimeoutExpired:
        return None
    return None if result.returncode == 255 else (result.returncode, result.stdout)


def dross_command_bytes(name, command, timeout=60):
    """As dross_command, preserving stdout byte-for-byte for guardian evidence."""
    try:
        result = subprocess.run(dross_ssh(name, command), stdin=subprocess.DEVNULL,
                                capture_output=True, timeout=timeout)
    except subprocess.TimeoutExpired:
        return None
    return None if result.returncode == 255 else (result.returncode, result.stdout)


def read_disk_programs(path):
    """A build's disk-programs.tar as (image id, {sha256: bytes}, list bytes), checked: one list, every file it names
    there under its own SHA-256, nothing else."""
    import tarfile
    with tarfile.open(path) as archive:
        files = {member.name: archive.extractfile(member).read() for member in archive.getmembers() if member.isfile()}
    lists = [name for name in files if re.fullmatch(rf'{VAIO_DISK_IMAGES}/[0-9a-f]{{32}}/programs', name)]
    if len(lists) != 1:
        raise SystemExit(f'{path}: {len(lists)} program lists, not one')
    image = lists[0].split('/')[-2]
    store = {}
    for line in files[lists[0]].decode().splitlines():
        program, sha = line.split(' ')
        data = files.get(f'{VAIO_DISK_STORE}/{sha}')
        if data is None or hashlib.sha256(data).hexdigest() != sha:
            raise SystemExit(f'{path}: {program}\'s file is missing or not {sha[:12]}')
        store[sha] = data
    if set(files) != {lists[0], *(f'{VAIO_DISK_STORE}/{sha}' for sha in store)}:
        raise SystemExit(f'{path}: files besides the list and the programs it names')
    return image, store, files[lists[0]]


def disk_room(name, root):
    """(the SHA-256s in the store at ROOT, the data disk's free bytes) on the running Dross."""
    answer = dross_command(name, f'mkdir -p {root} && ls {root} && echo -- && df -k {root}', timeout=120)
    if answer is None or answer[0] != 0:
        raise SystemExit(f'{name}: could not read the disk programs\' store: {answer}')
    listing, _, df = answer[1].partition('--\n')
    try:
        free = int(df.strip().splitlines()[-1].split()[-3]) << 10
    except (IndexError, ValueError):
        raise SystemExit(f'{name}: could not read the data disk\'s free space: {df!r}')
    return set(listing.split()), free


def ship_disk_programs(name, path, boot_sha256, room=0, keep=()):
    """The image's disk programs (PATH, a build's disk-programs.tar) onto the running Dross's data disk, before its
    boot.bin: each program its store lacks, checked locally by SHA-256, then the image's list, and BOOT_SHA256 added to the
    boot images that use that list. Only VAIO_DISK_STORE and VAIO_DISK_IMAGES are written; the user's files aren't.
    ROOM is what else the install will write there (the staged boot.bin). Where the disk lacks room for the two and
    VAIO_DISK_SPARE, discard only leftovers from images neither slot names. The old slots (both of them) must remain
    usable if staging or boot-update fails, and bin/VERSION may hold newer programs shipped by the user."""
    image, store, listing = read_disk_programs(path)
    disk = vaio_staging()
    root, lists = f'{disk}/{VAIO_DISK_STORE}', f'{disk}/{VAIO_DISK_IMAGES}/{image}'

    def needed(have):
        missing = sorted(sha for sha in store if sha not in have)
        return missing, sum(len(store[sha]) for sha in missing) + room + VAIO_DISK_SPARE
    have, free = disk_room(name, root)
    missing, need = needed(have)
    if free < need and keep:
        prune_disk_programs(name, keep)
        have, free = disk_room(name, root)
        missing, need = needed(have)
    if free < need:
        raise SystemExit(f'{name}: the data disk has {free >> 20} MiB free, and this install needs {need >> 20} MiB '
                         f'({len(missing)} disk programs, the boot image and {VAIO_DISK_SPARE >> 20} MiB to spare). '
                         'Nothing was installed.')
    answer = dross_command(name, f'mkdir -p {lists}', timeout=60)
    if answer is None or answer[0] != 0:
        raise SystemExit(f'{name}: could not make the image\'s list folder: {answer}')
    started, sent = time.monotonic(), 0
    for sha in missing:
        data = store[sha]
        # SSH's own checks cover the bytes on the way, and cat's status their writing; the size is checked without
        # reading the file back. Reading 55 MB of programs back through unixd (sha256sum) takes the 112 MB machine's
        # memory: fsd pages them in for the reader and keeps them, and a 2026-12-12 QEMU run ran out. Hashing them as
        # they arrive (tee into sha256sum) went at a few KB/s, as tee writes 1 KiB at a time.
        try:
            copy = subprocess.run(dross_ssh(name, f'cat > {root}/{sha}.part && ls -ln {root}/{sha}.part'), input=data,
                                  capture_output=True, timeout=max(600, len(data) // 50000))
        except subprocess.TimeoutExpired:
            raise SystemExit(f'{name}: sending a disk program ({sha[:12]}) took too long; nothing else was changed')
        listed = copy.stdout.decode(errors='replace').split()
        if copy.returncode != 0 or len(listed) < 5 or listed[4] != str(len(data)):
            raise SystemExit(f'{name}: a disk program ({sha[:12]}, {len(data)} bytes) arrived damaged or not at all '
                             f'({copy.returncode}, {" ".join(listed)[:120]!r}, '
                             f'{copy.stderr.decode(errors="replace").strip()!r}); the image\'s list was not written')
        sent += len(data)
    if missing:
        command = f'cd {root} && ' + ' && '.join(f'mv {sha}.part {sha}' for sha in missing)
        try:
            moved = subprocess.run(dross_ssh(name, command), stdin=subprocess.DEVNULL, capture_output=True, text=True,
                                   timeout=120)
        except subprocess.TimeoutExpired:
            moved = None
        if moved is None or moved.returncode != 0:
            raise SystemExit(f'{name}: could not put the disk programs in the store: '
                             f'{moved and (moved.returncode, moved.stderr.strip())}')
    # The list last, whole: the launcher reads only a list whose programs are all there.
    try:
        written = subprocess.run(dross_ssh(name, f'cat > {lists}/programs.part && mv {lists}/programs.part {lists}/programs'
                                           f' && (grep -qx {boot_sha256} {lists}/boot-images 2>/dev/null'
                                           f' || echo {boot_sha256} >> {lists}/boot-images) && sync'),
                                 input=listing, capture_output=True, timeout=120)
    except subprocess.TimeoutExpired:
        written = None
    if written is None or written.returncode != 0:
        raise SystemExit(f'{name}: could not write the image\'s list of disk programs ({image})')
    say(f'{name}: disk programs {image}: {len(store)} programs, {len(missing)} sent ({sent >> 20} MiB) in '
        f'{time.monotonic() - started:.0f} s, the rest already there')
    return image


def prune_disk_programs(name, keep):
    """Removes the disk programs of images the slots no longer hold: every list in VAIO_DISK_IMAGES whose boot-images
    names none of KEEP (boot.bin SHA-256s: the boot and previous images), then every file in the store no list kept
    names, and parts a broken send left. Never touches the ship folder (bin/VERSION)."""
    disk = vaio_staging()
    images, root = f'{disk}/{VAIO_DISK_IMAGES}', f'{disk}/{VAIO_DISK_STORE}'
    answer = dross_command(name, f'cd {images} && for d in *; do [ -d "$d" ] || continue; echo "image $d";'
                                 ' sed "s/^/boot /" "$d/boot-images" || exit 1; sed "s/^/has /" "$d/programs" || exit 1;'
                                 f' done && echo -- && ls {root}', timeout=120)
    if answer is None or answer[0] != 0:
        say(f'{name}: could not read the disk programs to tidy them; left as they are')
        return
    table, _, stored = answer[1].partition('--\n')
    lists, current = {}, None
    for line in table.splitlines():
        word, _, rest = line.partition(' ')
        if word == 'image':
            current = rest if re.fullmatch(r'[0-9a-f]{32}', rest) else None
            if current:
                lists[current] = {'boot': set(), 'has': set()}
        elif current and word in ('boot', 'has'):
            lists[current][word].add(rest.split()[-1])
    kept = {image for image, record in lists.items() if record['boot'] & keep}
    gone = sorted(set(lists) - kept)
    needed = set().union(*(lists[image]['has'] for image in kept)) if kept else set()
    stale = sorted(file for file in stored.split()
                   if (re.fullmatch(r'[0-9a-f]{64}', file) and file not in needed)
                   or re.fullmatch(r'[0-9a-f]{64}\.part', file))
    if not kept:
        # No list for either image: the store may be what an older image's install left. Nothing is removed.
        say(f'{name}: no disk programs listed for the slots\' images; nothing removed')
        return
    if gone or stale:
        command = ' && '.join([*(f'rm -r {images}/{image}' for image in gone), *(f'rm {root}/{file}' for file in stale),
                               'sync'])
        answer = dross_command(name, command, timeout=300)
        if answer is None or answer[0] != 0:
            say(f'{name}: tidying the disk programs failed ({answer}); they stay')
            return
    say(f'{name}: disk programs kept for {len(kept)} image(s); removed {len(gone)} list(s) and {len(stale)} file(s)')


def parse_slots(text):
    """boot-update's report (boot_slots::update::report) as {'slot', 'boot', 'previous', 'trial', 'rollback'}: each
    image (bytes, sha256) or None, the trial's id or None."""
    lines = dict(line.split(' ', 1) for line in text.strip().splitlines() if ' ' in line)
    if not {'slot', 'boot', 'previous', 'trial', 'rollback'} <= set(lines):
        raise ValueError(f'not a slots report: {text!r}')

    def image(value):
        if value == 'none':
            return None
        size, sha = value.split()
        return int(size), sha
    return {'slot': lines['slot'], 'boot': image(lines['boot']), 'previous': image(lines['previous']),
            'trial': None if lines['trial'] == 'none' else lines['trial'], 'rollback': lines['rollback'] == 'yes'}


def vaio_state(name):
    """{'uptime': seconds, 'slots': parse_slots or None, 'result': boot-update's last line,
    'updating': staged boot image or pending request} from the running Dross, or
    None if it doesn't answer."""
    staging = vaio_staging()
    update = f'{staging}/.dross-boot/update'
    # Check before the slots: pending vanishes *before* the copy. The staged file stays until
    # the result has been published. Do not start a new upload over either file.
    answer = dross_command(name, f'cut -d" " -f1 /proc/uptime; echo --; '
                                 f'if test -e {update}/pending || test -e {update}/boot.bin; then echo busy; fi; '
                                 f'echo --; cat {staging}/.dross-boot/slots 2>/dev/null; '
                                 f'echo --; cat {staging}/.dross-boot/update/result 2>/dev/null; true')
    if answer is None or answer[0] != 0:
        return None
    parts = answer[1].split('--\n', 3)
    if len(parts) != 4:
        return None
    uptime, updating, slots, result = parts
    try:
        report = parse_slots(slots) if slots.strip() else None
    except ValueError:
        report = None
    return {'uptime': float(uptime.strip() or 0), 'slots': report, 'result': result.strip(), 'updating': bool(updating.strip())}


def parse_vaio_power(text):
    """Require a recent validated ACPI sample with adapter online and usable battery reserve."""
    uptime, separator, log = text.partition('--\n')
    if not separator:
        raise ValueError('missing uptime or ACPI sample separator')
    try:
        now_ns = round(float(uptime.strip()) * 1_000_000_000)
    except ValueError as error:
        raise ValueError('invalid uptime') from error
    lines = [line for line in log.splitlines() if line]
    match = VAIO_POWER_SAMPLE.search(lines[-1]) if lines else None
    if match is None or match.end() != len(lines[-1]):
        raise ValueError('no validated ACPI power sample')
    values = {key: int(value) for key, value in match.groupdict().items()}
    adapter, capacity, voltage, fields, flag_bits = 1 << 10, 1 << 0, 1 << 1, (1 << 11) - 1, 0x7c0
    age = now_ns - values['started']
    if (values['generation'] == 0 or values['valid'] == 0 or values['valid'] & ~fields
            or values['flags'] & ~(values['valid'] & flag_bits)
            or values['started'] > values['finished']
            or values['finished'] - values['started'] > 3_000_000_000
            or not 0 <= age <= VAIO_POWER_MAX_AGE_NS):
        raise ValueError(f'ACPI power sample is stale or from the future ({age} ns)')
    if values['valid'] & adapter == 0 or values['flags'] & adapter == 0:
        raise ValueError('AC adapter is not known online')
    if values['valid'] & capacity == 0 or not VAIO_POWER_MIN_CAPACITY <= values['capacity'] <= 100:
        raise ValueError('battery capacity is missing or below the write floor')
    if values['valid'] & voltage == 0 or not 1 <= values['voltage'] < 65_535:
        raise ValueError('battery voltage is missing or invalid')
    values['age_ns'] = age
    return values


def vaio_power_safe(name):
    """Read and validate the latest physical power sample, immediately and without changing the machine."""
    answer = dross_command(
        name,
        "cut -d' ' -f1 /proc/uptime; echo --; grep 'powerd: ACPI sample' /disk/log/kernel.log | tail -n 3",
        timeout=30,
    )
    if answer is None or answer[0] != 0:
        raise SystemExit(f'{name}: could not read current AC power evidence; nothing was changed')
    try:
        return parse_vaio_power(answer[1])
    except ValueError as error:
        raise SystemExit(f'{name}: AC power gate failed: {error}; nothing was changed') from error


def next_image(slots):
    """The SHA-256 of what the next start loads: previous.bin under the rollback marker, boot.bin otherwise (a trial
    still marked is that one start of boot.bin)."""
    image = slots['previous'] if slots['rollback'] else slots['boot']
    return image and image[1]


def vaio_port(port, timeout=3):
    """`open`, `refused` (a TCP stack is up at the VAIO's address, nothing listens) or `silent` (nothing answers)."""
    import socket
    try:
        with socket.create_connection((VAIO_ADDRESS, port), timeout=timeout):
            return 'open'
    except ConnectionRefusedError:
        return 'refused'
    except OSError:
        return 'silent'


def xp_telnet_answers(timeout=3):
    """Whether XP is up with its telnet service (started at every boot since `xp.py setup`). As with
    xp_answers(refused=False), a refused connection doesn't count: Dross's network refuses telnet's port too."""
    return vaio_port(23, timeout) == 'open'


def vaio_unreachable(name, files=None):
    """What to say when the VAIO's Dross doesn't answer on SSH: by what does answer there."""
    if vaio_port(22) == 'open':
        return (f'{name}: Dross answers on SSH at {VAIO_ADDRESS} but takes none of the keys kept in {machine_state(name)/"keys"} '
                '(each install keeps its build\'s), or the command failed there.')
    if xp_telnet_answers():
        where = f' (this build\'s are in {files})' if files else ''
        return (f'{name}: Dross does not answer on SSH at {VAIO_ADDRESS}, and XP is up on the cable. If D: has never been '
                f'set up for Dross, once: python3 vaio/xp.py resident BOOT_BIN G2LDR G2LDR_MBR with the build\'s boot.bin, '
                f'g2ldr and g2ldr.mbr{where}, then python3 vaio/xp.py restart. If it has been: python3 vaio/xp.py restart '
                'starts GRUB\'s default, Dross from D:. Kits still go through XP: python3 vaio/xp.py boot KERNEL BUNDLE.')
    if vaio_port(23) == 'refused':
        return (f'{name}: something at {VAIO_ADDRESS} refuses both SSH and telnet: Dross still starting (its SSH server '
                'comes last), or XP without its telnet service (python3 vaio/xp.py setup starts it at every boot).')
    return (f'{name}: neither Dross (SSH) nor XP (telnet) answers at {VAIO_ADDRESS}: see the machine. It may be off, '
            'in a menu, or stopped in the BIOS at "0211: Keyboard error" waiting for F1 (a warm restart after USB does '
            'that), or the USB Ethernet adapter may need replugging.')


def trial_reported(slots, sha):
    """Whether the slots' report (parse_slots) shows SHA installed as a trial."""
    return bool(slots and slots['boot'] and slots['boot'][1] == sha and slots['trial'])


def vaio_trial_reported(name, sha):
    """vaio_state once the slots' report shows the trial (SHA) boot-update's result says it installed, or after
    VAIO_REPORT_WAIT: boot-update writes its result first and the report after removing the staged image, which on the
    VAIO's disk can take a while. A restart before then would cut that short."""
    deadline = time.monotonic() + VAIO_REPORT_WAIT
    state = vaio_state(name)
    while not trial_reported(state and state['slots'], sha) and time.monotonic() < deadline:
        time.sleep(3)
        state = vaio_state(name) or state
    return state


def install_vaio_dross(name, built, dry=False):
    """The build's boot.bin into the VAIO's boot slots as a trial, over SSH to the running Dross (ship_boot, SHA-256
    checked there and by boot-update). `dry`: the build's files fetched and checked, the slots read, nothing sent."""
    artifacts = built['image']['artifacts']
    missing = [f for f in VAIO_DROSS_FILES if f not in artifacts]
    if missing:
        raise SystemExit(f'{name}: the build of {built["source"][:12]} has no {" or ".join(missing)}: it is from before '
                         f'Dross lived on D:. Build again: cargo xtask build {name}. Nothing on the VAIO was changed.')
    running = active_session(name)
    if running:
        if (target_config(name).get('run') in ('vaio-writer-trial', 'vaio-writer-authorized')
                and running.get('run') == 'vaio-dross'
                and running.get('guardian', {}).get('guardian_mode') == 'resident'
                and running.get('guardian', {}).get('rollback_action') == 'none-stock'):
            raise SystemExit(f'{name}: the exact resident guardian is still running; '
                             'cargo xtask stop vaio-cms-guardian first, then install again')
        raise SystemExit(f'{name} is running a session; cargo xtask stop {name} first')
    authorization = None
    out = machine_state(name)/'installs'/stamp()
    out.mkdir(parents=True)
    host, directory = built['directory'].split(':', 1)
    sys.path.insert(0, str(DROSS/'tools'))
    import pinned
    for file in VAIO_DROSS_FILES:
        source = f'{directory}/{file}' if local(host) else f'{host}:{directory}/{file}'
        run(['cp' if local(host) else 'scp', *([] if local(host) else ['-q']), source, out/file])
        if pinned.file_sha256(out/file) != artifacts[file]['sha256']:
            raise SystemExit(f'{name}: {file} from {host} is not what the build recorded; nothing was installed')
    key = keep_vaio_key(name, Path(directory, 'ssh-client').read_bytes() if local(host) else
                        subprocess.check_output(['ssh', host, f'cat {shlex.quote(directory)}/ssh-client']))
    sha = artifacts['boot.bin']['sha256']
    if dry:
        say(f'{name}: build {built["source"][:12]}: {", ".join(VAIO_DROSS_FILES)} fetched to {out} and checked against '
            'its record')
        programs = read_disk_programs(out/'disk-programs.tar')
        say(f'{name}: would send the store\'s missing disk programs of {programs[0]} ({len(programs[1])} programs, '
            f'{sum(map(len, programs[1].values())) >> 20} MiB) to the running Dross\'s data disk')
        say(f'{name}: would read the slots from the running Dross at {VAIO_ADDRESS}, then send boot.bin '
            f'({artifacts["boot.bin"]["bytes"] >> 20} MiB, {sha[:12]}) there over SSH as a trial '
            '(desktop/tools/ship_boot.py), which boot-update installs')
        return
    state = vaio_state(name)
    if state is None:
        raise SystemExit(vaio_unreachable(name, out))
    if state.get('updating'):
        raise SystemExit(f'{name}: boot-update still has a staged image. Wait for the result and slots report; '
                         'do not restart or replace it. Nothing was sent.')
    slots = state['slots']
    if slots is None:
        raise SystemExit(f'{name}: Dross answers but has no slots report ({vaio_staging()}/.dross-boot/slots): it is not '
                         f'running from D:\'s boot slots. Is this a kit? Restart it into GRUB\'s default, or set D: up '
                         f'once from XP (python3 vaio/xp.py resident ...). Nothing was installed.')
    if slots['slot'] == 'trial' and slots['trial']:
        raise SystemExit(f'{name}: the running start is a trial boot-update has not confirmed ({state["result"]}); a new '
                         f'image now would be confirmed without its own booted OK. Restart it (cargo xtask stop {name}) '
                         'and install then. Nothing was installed.')
    fallback_install = fallback = fallback_target = fallback_built = None
    if target_config(name).get('run') in ('vaio-guardian-qualify', 'vaio-writer-trial',
                                          'vaio-writer-authorized'):
        writer = target_config(name).get('run') in ('vaio-writer-trial', 'vaio-writer-authorized')
        fallback_target = 'vaio-cms-guardian' if writer else 'vaio'
        fallback_build_path = STATE/f'{fallback_target}/build.json'
        fallback_install = installed_record(fallback_target)
        fallback = slots['boot'] and slots['boot'][1]
        if not fallback_build_path.exists() or not fallback_install:
            raise SystemExit(f'{name}: no {fallback_target} build and install receipt proves the fallback; nothing was sent')
        fallback_built = json.loads(fallback_build_path.read_text())
        # Records written before target aliases existed have no target field;
        # the ordinary vaio state path plus exact source and artifact hashes
        # still binds that legacy receipt unambiguously.
        allowed_target = (fallback_target,) if writer else (None, fallback_target)
        if (fallback_install.get('target') not in allowed_target
                or fallback_install.get('method') != 'vaio-dross'
                or fallback_install.get('source') != fallback_built.get('source')
                or fallback_install.get('boot_sha256') != fallback
                or fallback_built.get('image', {}).get('artifacts', {}).get('boot.bin', {}).get('sha256') != fallback):
            raise SystemExit(f'{name}: the current fallback {str(fallback)[:12]} is not the exact installed '
                             f'{fallback_target} build receipt; nothing was sent')
        if writer:
            prior = latest_safe_guardian_result('vaio-cms-guardian', fallback_install['source'], fallback)
            if prior is None:
                raise SystemExit(f'{name}: no finished resident guardian session proves exact stock fallback; '
                                 'nothing was sent')
    # The image's disk programs first, so that its first start finds them.
    already = slots['boot'] and slots['boot'][1] == sha and not slots['rollback']
    if not already and (slots['trial'] or slots['rollback']):
        raise SystemExit(f'{name}: another trial or rollback is pending. Let the next start settle first. Nothing was installed.')
    if target_config(name).get('run') == 'vaio-writer-authorized':
        power = vaio_power_safe(name)
        authorization = reserve_vaio_authorization(name)
        authorization['power'] = power
    keep = {slots[key][1] for key in ('boot', 'previous') if slots[key]}
    programs = ship_disk_programs(name, out/'disk-programs.tar', sha, room=0 if already else artifacts['boot.bin']['bytes'],
                                  keep=keep)
    record = {'source': built['source'], 'target': name, 'out': str(out), 'installed_utc': stamp(),
              'method': 'vaio-dross',
              'boot_sha256': sha, 'ssh_key': str(key), 'disk_programs': programs}
    if authorization is not None:
        record.update(authorization=authorization['authorization'], authorization_consumed=True,
                      authorization_consumed_utc=authorization['consumed_utc'])
    if fallback_install is not None:
        record.update(fallback_target=fallback_target, fallback_source=fallback_install['source'],
                      fallback_sha256=fallback)
        if writer:
            record.update(fallback_guardian_session=prior['out'],
                          fallback_guardian_report=prior['guardian_report'],
                          fallback_install_record=fallback_install)
    if already:
        say(f'{name}: {built["source"][:12]} is already the VAIO\'s boot image')
        prune_disk_programs(name, {sha, *([slots['previous'][1]] if slots['previous'] else [])})
        save(machine_state(name)/'installed.json', dict(record, trial=slots['trial'],
                                                        previous_sha256=slots['previous'] and slots['previous'][1]))
        return
    sys.path.insert(0, str(DROSS/'desktop/tools'))
    import ship_boot
    say(f'{name}: sending {built["source"][:12]}\'s boot.bin ({artifacts["boot.bin"]["bytes"] >> 20} MiB) to the '
        f'running Dross as a trial ({out})')
    started = time.monotonic()
    try:
        result = ship_boot.ship_boot(f'root@{VAIO_ADDRESS}', 'vaio', out/'boot.bin', trial=True, restart=True,
                                     restart_after=False, key=vaio_keys(name), stream=True, result_wait=VAIO_INSTALL_WAIT,
                                     log=lambda line: say(f'{name}: {line}'))
    except ship_boot.NotInstalled as error:
        # boot-update refused it, saying why (a second install in one start, which would take the image being paged
        # from out of the slots): that, and nothing else; no restart and no second try.
        if not error.result:
            raise SystemExit(f'{name}: no boot-update result within {VAIO_INSTALL_WAIT} s. Installation status unknown; '
                             'do not restart or retry until the result and slots are checked.')
        if 'not installed:' in error.result:
            raise SystemExit(f'{name}: {error.result.partition("not installed:")[2].strip()}')
        raise SystemExit(f'{name}: install failed: {error} (boot-update: {error.result or "no result"}). The VAIO '
                         'still boots what it did.')
    except Exception as error:
        raise SystemExit(f'{name}: install failed: {error}. Check the update result and slots before restarting or retrying.')
    (out/'boot-update-result').write_text(result+'\n')
    state = vaio_trial_reported(name, sha) if result.startswith(f'installed {sha} trial') else vaio_state(name)
    slots = state and state['slots']
    if not result.startswith(f'installed {sha} trial') or not trial_reported(slots, sha):
        raise SystemExit(f'{name}: boot-update did not report this trial: {result!r}, slots {slots}')
    # The trial's programs and the previous image's (its way back) stay; older images' go.
    prune_disk_programs(name, {sha, *([slots['previous'][1]] if slots['previous'] else [])})
    save(machine_state(name)/'installed.json', dict(record, trial=slots['trial'],
                                                    previous_sha256=slots['previous'] and slots['previous'][1]))
    if authorization is not None:
        update_vaio_authorization(
            name, 'reserved-before-install', 'trial-staged', staged_utc=stamp(), boot_sha256=sha,
            trial=slots['trial'], previous_sha256=slots['previous'] and slots['previous'][1],
            power=authorization['power'])
    say(f'{name}: installed {built["source"][:12]} as trial {slots["trial"][:12]}…-{slots["trial"].rsplit("-", 1)[-1]} in '
        f'{time.monotonic() - started:.0f} s; the next start tries it once. Start it with: cargo xtask run {name}')


def vaio_new_start(name, before, limit, message, every=5, since=None, stale=None):
    """Waits for Dross to answer from a new start, with boot-update's report written: SSH gone and back, or an uptime
    smaller than BEFORE's or than the seconds since SINCE (time.monotonic() before the restart was asked for, or this
    call; the session BEFORE was read from has been up longer than that, and a start after it less). A report equal to
    STALE (the last start's, where nothing removed it) is not this start's yet. Returns that state and the seconds it
    took; SystemExit with MESSAGE after LIMIT seconds, or if XP answers instead."""
    started, gone = time.monotonic(), False
    since = started if since is None else since
    while True:
        time.sleep(every)
        state = vaio_state(name)
        gone = gone or state is None
        if state is not None and state['slots'] is not None and (stale is None or state['slots'] != stale) and (
                gone or state['uptime'] < before['uptime'] or state['uptime'] < time.monotonic()-since):
            return state, time.monotonic()-started
        if state is None and xp_telnet_answers(timeout=1):
            raise SystemExit(f'{name}: XP answers on the cable, not Dross: GRUB started XP. '+vaio_unreachable(name))
        if time.monotonic()-started > limit:
            raise SystemExit(f'{name}: {message} {vaio_unreachable(name)}')


def forget_report(name):
    """Removes boot-update's report of this start, so that the next start's is the one read."""
    dross_command(name, f'rm -f {vaio_staging()}/.dross-boot/slots && sync')


def vaio_restart(name, out, before):
    """Sends a shell's reboot over SSH (restart=cycle: off, the clock's alarm, on), then waits for Dross to answer
    again from a new start with boot-update's report written (vaio_new_start): returns that state and the seconds since
    the reboot was sent (the SSH session that sent it may not end before the machine is off). Raises SystemExit if XP
    answers instead or nothing does within the limit."""
    forget_report(name)
    command = dross_ssh(name, 'reboot')
    sent = time.monotonic()
    try:
        result = subprocess.run(command, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=30)
        said = result.stdout+result.stderr+f'exit {result.returncode}'
    except subprocess.TimeoutExpired:
        said = 'no end in 30 s (the machine switches off before Dropbear closes the connection)'
    (out/'end-request.log').write_text(shlex.join(command)+'\n'+said+'\n')
    limit = VAIO_TRIAL_LIMIT+VAIO_CONFIRM_LIMIT
    state, _ = vaio_new_start(name, before, limit, f'Dross is not back {limit // 60} minutes after the reboot.',
                              since=sent)
    return state, time.monotonic()-sent


def vaio_logs(name, out):
    """The last two starts' kernel logs (logd's, on the data disk) and boot-update's files, into OUT."""
    staging = vaio_staging()
    for remote, local_name in ((f'{staging}/log/kernel.log', 'kernel.log'), (f'{staging}/log/kernel.1.log', 'kernel.1.log'),
                               (f'{staging}/.dross-boot/slots', 'slots'),
                               (f'{staging}/.dross-boot/update/result', 'boot-update-result')):
        answer = dross_command(name, f'cat {remote}', timeout=120)
        if answer is not None and answer[0] == 0:
            (out/local_name).write_text(answer[1])


def guardian_report_names(name):
    """The guardian evidence filenames at the data directory's root."""
    answer = dross_command(
        name,
        "for f in /disk/transmeta-flash-rollback-guard-*.txt; do "
        "if test -f \"$f\"; then basename \"$f\" || exit; fi; done",
        timeout=120,
    )
    if answer is None or answer[0] != 0:
        raise SystemExit(f'{name}: could not list rollback guardian evidence: {answer}')
    names = set(answer[1].splitlines())
    if any(VAIO_GUARDIAN_REPORT.fullmatch(value) is None for value in names):
        raise SystemExit(f'{name}: invalid rollback guardian evidence filename')
    return names


def writer_report_names(name):
    """The first-writer gate evidence filenames at the data directory's root."""
    answer = dross_command(
        name,
        "for f in /disk/transmeta-flash-first-write-gate-*.txt; do "
        "if test -f \"$f\"; then basename \"$f\" || exit; fi; done",
        timeout=120,
    )
    if answer is None or answer[0] != 0:
        raise SystemExit(f'{name}: could not list first-writer gate evidence: {answer}')
    names = set(answer[1].splitlines())
    if any(VAIO_WRITER_REPORT.fullmatch(value) is None for value in names):
        raise SystemExit(f'{name}: invalid first-writer gate evidence filename')
    return names


def validate_guardian_report(text, expected_mode, expected_nonce, expected_action='none-stock'):
    """Validate the durable report independently of the target-side parser."""
    if expected_mode not in ('qualify', 'resident'):
        raise ValueError('invalid guardian mode')
    try:
        encoded = text.encode('ascii')
    except UnicodeEncodeError as error:
        raise ValueError('report is not ASCII') from error
    if (len(encoded) > (32 << 10) - 56
            or not re.fullmatch(r'[0-9a-f]{32}', expected_nonce)
            or expected_nonce == '0' * 32
            or any(byte < 0x20 and byte != 0x0a or byte == 0x7f for byte in encoded)):
        raise ValueError('invalid report size, encoding, or nonce')
    fields = {}
    if not text.endswith('\n'):
        raise ValueError('report has no final newline')
    for line in text.removesuffix('\n').splitlines():
        if line.count('=') != 1:
            raise ValueError('malformed report line')
        key, value = line.split('=', 1)
        if (not re.fullmatch(r'[A-Za-z0-9_]+', key, flags=re.ASCII) or not value or '=' in value
                or not re.fullmatch(r'[!-~]+', value, flags=re.ASCII) or key in fields
                or 'refused' in key or 'error' in key):
            raise ValueError('invalid or duplicate report field')
        fields[key] = value
    exact = {
        'transmeta_romctl': '1', 'operation': 'rollback-guard',
        'guardian_mode': expected_mode, 'guardian_nonce': expected_nonce,
        'identity_expected': '1', 'initial_exact': '1', 'running_cms_banner_exact': '1',
        'running_cms_recovery': '0', 'rollback_bios_exact': '1',
        'rollback_protected_ranges_exact': '1',
        'rollback_recovery_sha256': 'fdc5fb2b1a8dc5de42c85b85b09df8b59558b883e40fb87e1a758ed4ebac489e',
        'rollback_recovery_exact': '1',
        'candidate_sha256': 'f1af4663df84cb1a746b6d7df0946dddad3c6571e79a59d726e05632eb2c7d8d',
        'candidate_derived_from_recovery': '1', 'candidate_derived_changed_bytes': '24',
        'candidate_hash_exact': '1', 'trial_watchdog_safe': '1',
        'rollback_bank0_repeat_equal': '1',
        'rollback_bank1_repeat_equal': '1', 'rollback_bank2_repeat_equal': '1',
        'rollback_bank0_sha256': 'e4c31dba69a994446e15495e503b8632f9101c77fa0d4fd23aed2adb317db74a',
        'rollback_bank2_sha256': 'd5ec9268677132dc677f9fa77d9123adb0becb6b2bb5d150e2278b3acbfb239d',
        'rollback_bank1_outside_sha256': '51dd6081d45501580ea3644489af323e44557df2cbb72c36eb9f2fed219cbac6',
        'a1_final': '06,06,06,06',
        'final_safe': '1', 'confirmed': '1',
    }
    if expected_mode == 'qualify':
        exact.update(guardian_slot='trial', flash_commands='0', rom_window_writes='0', erase_commands='0',
                     program_commands='0',
                     trial_watchdog='02000085', trial_watchdog_300s_exact='1')
    elif expected_mode == 'resident':
        exact.update(flash_commands='fixed-normal-sector-stock-restore-if-needed', flash_sector='0x0c')
        if fields.get('guardian_slot') not in ('boot', 'previous', 'trial'):
            raise ValueError('invalid resident guardian slot')
        if fields.get('trial_watchdog_300s_exact') not in ('0', '1'):
            raise ValueError('invalid resident watchdog state')
        try:
            watchdog = int(fields.get('trial_watchdog', ''), 16)
        except ValueError as error:
            raise ValueError('invalid resident watchdog value') from error
        if not 0 <= watchdog <= 0xffff_ffff or (watchdog & 0x0200_003f
                and watchdog != 0x0200_0085):
            raise ValueError('resident watchdog is neither stopped nor the exact trial timer')
        if fields['trial_watchdog_300s_exact'] != str(int(watchdog == 0x0200_0085)):
            raise ValueError('resident watchdog exact flag contradicts its value')
        if fields['guardian_slot'] == 'trial' and watchdog != 0x0200_0085:
            raise ValueError('resident trial did not inherit the exact watchdog')
    if expected_action == 'none-stock':
        exact.update(rollback_live_sector_stock='1', rollback_live_sector_candidate='0',
                     rollback_action='none-stock', rollback_erase_commands='0', rollback_program_commands='0')
    elif expected_mode == 'resident' and expected_action == 'stock-restored':
        exact.update(guardian_slot='previous', running_cms_recovery='0', rollback_live_sector_stock='0',
                     rollback_live_sector_candidate='1',
                     rollback_live_sector_sha256='f47e009b606251ea3a61b5f4570b0307afcdee2827bab6803252d3d1bacc1270',
                     rollback_action='stock-restored', rollback_stock_exact='1',
                     rollback_stock_second_read_exact='1',
                     rollback_after_explicit_06_register_exact='1',
                     rollback_after_explicit_06_bios_exact='1',
                     isa_47_readbacks='47,47,47,47', isa_identity_expected='1',
                     flash_write_decode_exact='1', protection_repeats_equal='1',
                     all_groups_unprotected='1', normal_groups_3_4_unprotected='1',
                     flash_command_writes='24', erase_commands='0', program_commands='0',
                     protection_probe_supported='1', pci_config_data_writes='26')
        try:
            commands = int(fields.get('rollback_commands', ''))
        except ValueError as error:
            raise ValueError('invalid stock restoration command count') from error
        if commands != 260216:
            raise ValueError('stock restoration command count is not exact')
    else:
        raise ValueError('invalid expected guardian action')
    if fields.get('rollback_action') == 'none-stock' and 'rollback_commands' in fields:
        raise ValueError('stock report contains flash commands')
    wrong = {key: (fields.get(key), value) for key, value in exact.items() if fields.get(key) != value}
    if wrong:
        raise ValueError(f'guardian fields do not match: {wrong}')
    if text.splitlines()[:2] != ['transmeta_romctl=1', 'operation=rollback-guard']:
        raise ValueError('report header is not exact')
    if text.splitlines()[-2:] != ['final_safe=1', 'confirmed=1']:
        raise ValueError('report ending is not exact')
    return fields


def read_guardian_report(name, filename, mode, out, copy='guardian-report.txt', expected_action='none-stock'):
    match = VAIO_GUARDIAN_REPORT.fullmatch(filename)
    if match is None:
        raise SystemExit(f'{name}: invalid rollback guardian evidence filename {filename!r}')
    nonce = match.group(1)
    answer = dross_command_bytes(name, f'cat /disk/{filename}', timeout=120)
    if answer is None or answer[0] != 0:
        raise SystemExit(f'{name}: could not read {filename}')
    try:
        text = answer[1].decode('ascii')
        fields = validate_guardian_report(text, mode, nonce, expected_action)
    except (UnicodeDecodeError, ValueError) as error:
        raise SystemExit(f'{name}: invalid durable guardian report {filename}: {error}')
    (out/copy).write_bytes(answer[1])
    return filename, fields, answer[1]


def read_new_guardian_report(name, before, mode, out):
    after = guardian_report_names(name)
    new = after - before
    if len(new) != 1:
        raise SystemExit(f'{name}: expected one new rollback report, found {len(new)}')
    filename = new.pop()
    return read_guardian_report(name, filename, mode, out)


def parse_evidence_report(text, expected_nonce):
    """Strict ASCII key/value evidence shared by the host-side validators."""
    try:
        encoded = text.encode('ascii')
    except UnicodeEncodeError as error:
        raise ValueError('report is not ASCII') from error
    if (len(encoded) > (32 << 10) - 56
            or not re.fullmatch(r'[0-9a-f]{32}', expected_nonce)
            or expected_nonce == '0' * 32
            or any(byte < 0x20 and byte != 0x0a or byte == 0x7f for byte in encoded)
            or not text.endswith('\n')):
        raise ValueError('invalid report size, encoding, newline, or nonce')
    fields = {}
    for line in text.removesuffix('\n').splitlines():
        if line.count('=') != 1:
            raise ValueError('malformed report line')
        key, value = line.split('=', 1)
        if (not re.fullmatch(r'[A-Za-z0-9_]+', key, flags=re.ASCII) or not value or '=' in value
                or not re.fullmatch(r'[!-~]+', value, flags=re.ASCII) or key in fields):
            raise ValueError('invalid or duplicate report field')
        fields[key] = value
    return fields


def validate_writer_report(text, expected_nonce):
    """Require the exact withheld path; no bank select or flash-write evidence."""
    fields = parse_evidence_report(text, expected_nonce)
    exact = {
        'transmeta_romctl': '1', 'operation': 'first-write',
        'flash_commands': 'fixed-normal-sector-write-with-stock-rescue',
        'flash_sector': '0x0c', 'restore_value': '0x06',
        'writer_mode': 'writer-withheld', 'writer_nonce': expected_nonce, 'writer_slot': 'trial',
        'baseline_bank3_bytes': '524288', 'baseline_bank3_zero': '42512', 'baseline_bank3_ff': '165295',
        'baseline_bank3_fnv1a': '15fd1be7',
        'baseline_bank3_first16': 'ffffffffffffffffffffffffffffffff',
        'baseline_bank3_last16': 'ea6a5500f0ffffffffffffffffffffff',
        'baseline_bank3_sha256': 'c41bece0836ac298156e0a4451c681d8715af49c8ea1b2df027e83127c5078ce',
        'baseline_bank3_exact': '1',
        'host_vendor': '0x1279', 'host_device': '0x0395',
        'isa_vendor': '0x10b9', 'isa_device': '0x1533',
        'pmu_vendor': '0x10b9', 'pmu_device': '0x7101',
        'a1_initial': '06,06,06,06', 'identity_expected': '1', 'initial_exact': '1',
        'trial_watchdog': '02000085', 'trial_watchdog_300s_exact': '1', 'trial_watchdog_safe': '1',
        'write_authorization_exact': '0', 'first_write_refused_before_bank_select': '1',
        'rom_window_writes': '0', 'erase_commands': '0', 'program_commands': '0',
        'a1_final': '06,06,06,06', 'pci_config_data_writes': '0', 'final_safe': '1', 'confirmed': '0',
    }
    allowed = set(exact)
    for prefix in ('host', 'isa', 'pmu'):
        for offset in range(0, 0x100, 0x10):
            key = f'{prefix}_{offset:02x}'
            value = fields.get(key, '')
            if not re.fullmatch(r'[0-9a-f]{32}', value):
                raise ValueError(f'invalid or missing {key}')
            allowed.add(key)
    wrong = {key: (fields.get(key), value) for key, value in exact.items() if fields.get(key) != value}
    if wrong or set(fields) != allowed:
        raise ValueError(f'writer fields do not match: {wrong}; extras {sorted(set(fields) - allowed)}')
    if (not fields['host_00'].startswith('79129503') or not fields['isa_00'].startswith('b9103315')
            or not fields['pmu_00'].startswith('b9100171') or fields['host_a0'][2:4] != '06'
            or fields['pmu_c0'][24:] != '85000002'):
        raise ValueError('writer configuration snapshot is not exact')
    header = ('transmeta_romctl=1\noperation=first-write\n'
              'flash_commands=fixed-normal-sector-write-with-stock-rescue\nflash_sector=0x0c\nrestore_value=0x06\n')
    ending = ('\na1_final=06,06,06,06\npci_config_data_writes=0\nfinal_safe=1\nconfirmed=0\n')
    if not text.startswith(header) or not text.endswith(ending):
        raise ValueError('writer report order is not exact')
    return fields


def validate_authorized_writer_report(text, expected_nonce):
    """Require the sole successful fixed candidate transaction and full readback."""
    fields = parse_evidence_report(text, expected_nonce)
    exact = {
        'transmeta_romctl': '1', 'operation': 'first-write',
        'flash_commands': 'fixed-normal-sector-write-with-stock-rescue',
        'flash_sector': '0x0c', 'restore_value': '0x06',
        'writer_mode': 'writer-authorized', 'writer_nonce': expected_nonce, 'writer_slot': 'trial',
        'identity_expected': '1', 'initial_exact': '1',
        'running_cms_banner_exact': '1', 'running_cms_recovery': '0',
        'trial_watchdog': '02000085', 'trial_watchdog_300s_exact': '1', 'trial_watchdog_safe': '1',
        'first_write_pmu_identity_exact': '1',
        'baseline_bank3_sha256': 'c41bece0836ac298156e0a4451c681d8715af49c8ea1b2df027e83127c5078ce',
        'baseline_bank3_exact': '1',
        'write_authorization_exact': '1', 'writer_present': '1', 'hardware_write_authorized': '1',
        'live_bios_sha256': 'c41bece0836ac298156e0a4451c681d8715af49c8ea1b2df027e83127c5078ce',
        'live_bios_exact': '1',
        'live_normal_sha256': 'fdc5fb2b1a8dc5de42c85b85b09df8b59558b883e40fb87e1a758ed4ebac489e',
        'live_recovery_sha256': 'fdc5fb2b1a8dc5de42c85b85b09df8b59558b883e40fb87e1a758ed4ebac489e',
        'live_normal_recovery_equal': '1', 'live_normal_recovery_exact': '1',
        'live_normal_slot_tail_exact': '1', 'candidate_banner_only': '1', 'candidate_changed_bytes': '24',
        'candidate_sha256': 'f1af4663df84cb1a746b6d7df0946dddad3c6571e79a59d726e05632eb2c7d8d',
        'candidate_hash_exact': '1',
        'candidate_sector_stock_sha256': 'a7a207d648747199ee19ab5af8ece88f49f37e0e2642e96ded42ec34a144286e',
        'candidate_sector_sha256': 'f47e009b606251ea3a61b5f4570b0307afcdee2827bab6803252d3d1bacc1270',
        'candidate_sector_changed_bytes': '24', 'candidate_sector_exact': '1',
        'planned_changed_sector_mask': '0x00001000', 'planned_changed_sector_count': '1',
        'planned_header_sector_only': '1', 'recovery_write_allowlisted': '0',
        'boot_oem_bios_write_allowlisted': '0', 'preflight_plan_exact': '1', 'preflight_supported': '1',
        'preflight_bank0_run1_sha256': 'e4c31dba69a994446e15495e503b8632f9101c77fa0d4fd23aed2adb317db74a',
        'preflight_bank0_run2_sha256': 'e4c31dba69a994446e15495e503b8632f9101c77fa0d4fd23aed2adb317db74a',
        'preflight_bank0_hash_exact': '1', 'preflight_bank0_repeat_equal': '1',
        'preflight_bank1_run1_sha256': 'a1e1dffe3c63f2a83584c9def1a2b246e98e419540378de2007724844135b276',
        'preflight_bank1_run2_sha256': 'a1e1dffe3c63f2a83584c9def1a2b246e98e419540378de2007724844135b276',
        'preflight_bank1_hash_exact': '1', 'preflight_bank1_repeat_equal': '1',
        'preflight_bank2_run1_sha256': 'd5ec9268677132dc677f9fa77d9123adb0becb6b2bb5d150e2278b3acbfb239d',
        'preflight_bank2_run2_sha256': 'd5ec9268677132dc677f9fa77d9123adb0becb6b2bb5d150e2278b3acbfb239d',
        'preflight_bank2_hash_exact': '1', 'preflight_bank2_repeat_equal': '1',
        'preflight_all_bank_hashes_exact': '1', 'preflight_all_bank_repeats_equal': '1',
        'first_write_preflight_exact': '1', 'first_write_stock_bank1_exact': '1',
        'first_write_candidate_bank1_plan_exact': '1', 'first_write_immediate_protection_exact': '1',
        'first_write_stock_bank1_sha256': 'a1e1dffe3c63f2a83584c9def1a2b246e98e419540378de2007724844135b276',
        'first_write_expected_bank1_sha256': 'aa415eab12f51dc86a8fc6fdfe33a1cb53fdf8be1b5e7bfcbbfd55fbbd06f2f4',
        'first_write_selected_stock_exact': '1', 'first_write_result': 'candidate',
        'first_write_bank1_sha256': 'aa415eab12f51dc86a8fc6fdfe33a1cb53fdf8be1b5e7bfcbbfd55fbbd06f2f4',
        'first_write_programmed_bytes': '65052', 'first_write_verified_bytes': '196608',
        'first_write_candidate_exact': '1', 'first_write_flash_command_writes': '260216',
        'first_write_after_explicit_06_register_exact': '1',
        'first_write_after_explicit_06_bios_exact': '1',
        'isa_47_readbacks': '47,47,47,47', 'isa_identity_expected': '1',
        'flash_write_decode_exact': '1', 'protection_repeats_equal': '1',
        'all_groups_unprotected': '1', 'normal_groups_3_4_unprotected': '1',
        'flash_command_writes': '24', 'erase_commands': '0', 'program_commands': '0',
        'protection_probe_supported': '1',
        'a1_final': '06,06,06,06', 'pci_config_data_writes': '28', 'final_safe': '1', 'confirmed': '1',
    }
    wrong = {key: (fields.get(key), value) for key, value in exact.items() if fields.get(key) != value}
    forbidden = [key for key in fields if 'refused' in key or 'error' in key
                 or key.startswith('first_write_restore_')]
    if wrong or forbidden:
        raise ValueError(f'authorized writer fields do not match: {wrong}; forbidden {forbidden}')
    if (not fields.get('host_00', '').startswith('79129503')
            or not fields.get('isa_00', '').startswith('b9103315')
            or not fields.get('pmu_00', '').startswith('b9100171')
            or fields.get('host_a0', '')[2:4] != '06'
            or fields.get('pmu_c0', '')[24:] != '85000002'):
        raise ValueError('authorized writer configuration snapshot is not exact')
    ending = ('\na1_final=06,06,06,06\npci_config_data_writes=28\nfinal_safe=1\nconfirmed=1\n')
    if not text.startswith('transmeta_romctl=1\noperation=first-write\n') or not text.endswith(ending):
        raise ValueError('authorized writer report order is not exact')
    return fields


def read_writer_report(name, filename, out, copy='writer-report.txt', authorized=False):
    match = VAIO_WRITER_REPORT.fullmatch(filename)
    if match is None:
        raise SystemExit(f'{name}: invalid first-writer gate evidence filename {filename!r}')
    answer = dross_command_bytes(name, f'cat /disk/{filename}', timeout=120)
    if answer is None or answer[0] != 0:
        raise SystemExit(f'{name}: could not read {filename}')
    try:
        validator = validate_authorized_writer_report if authorized else validate_writer_report
        fields = validator(answer[1].decode('ascii'), match.group(1))
    except (UnicodeDecodeError, ValueError) as error:
        raise SystemExit(f'{name}: invalid durable first-writer gate report {filename}: {error}')
    (out/copy).write_bytes(answer[1])
    return filename, fields, answer[1]


def installed_vaio_build(name, built):
    """Return this target's exact installed image, never a same-revision image
    built with another guardian mode."""
    expected = built['image']['artifacts']['boot.bin']['sha256']
    installed = installed_record(name)
    if (not installed or installed.get('source') != built['source']
            or installed.get('method') != 'vaio-dross'
            or installed.get('target') != name
            or installed.get('boot_sha256') != expected):
        raise SystemExit(f'{name}: this target\'s exact build ({built["source"][:12]}, boot.bin '
                         f'{expected[:12]}) is not installed; run: cargo xtask install {name}')
    return installed


def run_vaio_guardian_qualify(name, built, seconds):
    """Boot the stock-only guardian as a trial, require its durable evidence,
    then require its unconfirmed cold-cycle path to restore the previous image.
    The still-armed watchdog is the bounded fallback if startup hangs."""
    installed = installed_vaio_build(name, built)
    out = session_dir(name)/stamp()
    out.mkdir(parents=True)
    before = vaio_state(name)
    if before is None:
        raise SystemExit(vaio_unreachable(name, installed.get('out')))
    if before.get('updating'):
        raise SystemExit(f'{name}: boot-update still has a staged image. Refusing to restart.')
    slots, want = before['slots'], installed['boot_sha256']
    if (slots is None or slots['slot'] == 'trial' or not slots['trial'] or slots['rollback']
            or slots['trial'] != installed.get('trial') or next_image(slots) != want or not slots['previous']):
        raise SystemExit(f'{name}: qualification requires the installed image to be the next armed trial with a previous image')
    previous = slots['previous'][1]
    if installed.get('previous_sha256') != previous:
        raise SystemExit(f'{name}: the previous image is not the one recorded by this qualification install')
    ordinary_build_path = STATE/'vaio/build.json'
    ordinary_built = json.loads(ordinary_build_path.read_text()) if ordinary_build_path.exists() else {}
    if (installed.get('fallback_sha256') != previous
            or installed.get('fallback_source') != ordinary_built.get('source')
            or ordinary_built.get('image', {}).get('artifacts', {}).get('boot.bin', {}).get('sha256') != previous):
        raise SystemExit(f'{name}: the previous image is not the exact ordinary VAIO fallback build receipt')
    reports = guardian_report_names(name)
    session = {'out': str(out), 'source': built['source'], 'started_utc': stamp(), 'seconds': seconds,
               'run': 'vaio-guardian-qualify', 'address': VAIO_ADDRESS,
               'boot_sha256': want, 'previous_sha256': previous, 'trial': slots['trial']}
    save(machine_state(name)/'session.json', session)
    say(f'{name}: starting the stock-only trial; it must prove stock and return by cold cycle ({out})')
    started = time.monotonic()
    forget_report(name)
    command = dross_ssh(name, 'reboot')
    try:
        result = subprocess.run(command, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=30)
        said = result.stdout + result.stderr + f'exit {result.returncode}'
    except subprocess.TimeoutExpired:
        said = 'no end in 30 s (the machine switches off before Dropbear closes the connection)'
    (out/'end-request.log').write_text(shlex.join(command)+'\n'+said+'\n')
    deadline, trial_uptime = time.monotonic() + VAIO_START_LIMIT, None
    filename = fields = first_report = error = None
    while time.monotonic() < deadline:
        time.sleep(5)
        live = vaio_state(name)
        if live is not None and live['slots'] is None:
            try:
                new_reports = guardian_report_names(name) - reports
            except SystemExit as failure:
                error = str(failure)
                break
            if not new_reports:
                continue
            if len(new_reports) != 1:
                error = f'expected one new rollback report, found {len(new_reports)}'
                break
            try:
                filename = new_reports.pop()
                filename, fields, first_report = read_guardian_report(name, filename, 'qualify', out)
            except SystemExit as failure:
                error = str(failure)
                break
            trial_uptime = live['uptime']
            break
        if live is not None and live['slots'] is not None:
            error = f'qualification trial was not observed before slot {live["slots"]["slot"]} returned'
            break
    if trial_uptime is None and error is None:
        error = 'qualification trial did not become observable before its cold-cycle/watchdog bound'
    # The report is visible only after the saver has synced and read it back.
    # Its exact watchdog fields prove GRUB armed the fallback for this start.
    if error is None:
        session['guardian_report'] = filename
        session['guardian'] = fields
        session['trial_seen_utc'] = stamp()
        save(machine_state(name)/'session.json', session)
        say(f'{name}: exact stock report {filename} is durable; waiting for its cold-cycle return')
        prior = {'uptime': trial_uptime, 'slots': None}
        try:
            state, seconds_to_previous = vaio_new_start(
                name, prior, VAIO_TRIAL_LIMIT,
                f'the qualified trial has not cold-cycled to the previous image (evidence: {out}).',
                every=5, stale=None)
        except SystemExit as failure:
            state, seconds_to_previous, error = None, None, str(failure)
    else:
        state, seconds_to_previous = None, None
    slots = state and state['slots']
    if error is None and not safe_qualification_state(state, previous):
        error = f'cold-cycle did not restore exact previous image {previous[:12]}'
    if error is None:
        try:
            _, _, second_report = read_guardian_report(
                name, filename, 'qualify', out, copy='guardian-report-reread.txt')
            if second_report != first_report:
                error = 'durable guardian report changed between exact reads'
        except SystemExit as failure:
            error = str(failure)
    vaio_logs(name, out)
    if error is None:
        sys.path.insert(0, str(STABILITY))
        import desktop_ready
        log = (out/'kernel.1.log').read_text(errors='replace') if (out/'kernel.1.log').exists() else ''
        ready, problems = desktop_ready.readiness(log, built['source'])
        if not ready:
            error = 'qualification desktop was not ready before watchdog: ' + '; '.join(problems)
    safe = safe_qualification_state(state, previous)
    result = {'phase': 'finished', 'status': 'pass' if error is None else 'fail', 'safe_to_release': safe,
              'error': error,
              'slots': slots, 'guardian_report': filename, 'guardian': fields,
              'trial_observed_uptime_seconds': round((trial_uptime or 0)),
              'cold_cycle_return_seconds': seconds_to_previous and round(seconds_to_previous),
              'finished_utc': stamp()}
    save(out/'result.json', result)
    if safe:
        (machine_state(name)/'session.json').unlink(missing_ok=True)
    if error:
        suffix = '' if safe else ' Session custody is retained; run status/stop to reconcile the machine.'
        raise SystemExit(f'{name}: qualification failed: {error}. Evidence: {out}.{suffix}')
    say(f'{name}: qualification passed; stock evidence is durable and the cold cycle restored {previous[:12]} ({out})')


def run_vaio_writer_trial(name, built, seconds):
    """Boot the writer with authority withheld, require its exact refusal, then
    require the resident guardian to return and independently prove stock."""
    installed = installed_vaio_build(name, built)
    out = session_dir(name)/stamp()
    out.mkdir(parents=True)
    before = vaio_state(name)
    if before is None:
        raise SystemExit(vaio_unreachable(name, installed.get('out')))
    if before.get('updating'):
        raise SystemExit(f'{name}: boot-update still has a staged image. Refusing to restart.')
    slots, want = before['slots'], installed['boot_sha256']
    if (slots is None or slots['slot'] == 'trial' or not slots['trial'] or slots['rollback']
            or slots['trial'] != installed.get('trial') or next_image(slots) != want or not slots['previous']):
        raise SystemExit(f'{name}: writer qualification requires the installed image to be the next armed trial')
    previous = slots['previous'][1]
    guardian_build_path = STATE/'vaio-cms-guardian/build.json'
    guardian_built = json.loads(guardian_build_path.read_text()) if guardian_build_path.exists() else {}
    if (installed.get('previous_sha256') != previous or installed.get('fallback_sha256') != previous
            or installed.get('fallback_target') != 'vaio-cms-guardian'
            or installed.get('fallback_source') != guardian_built.get('source')
            or guardian_built.get('image', {}).get('artifacts', {}).get('boot.bin', {}).get('sha256') != previous
            or not installed.get('fallback_guardian_report')):
        raise SystemExit(f'{name}: the previous image is not the exact confirmed resident guardian receipt')
    writer_reports, guardian_reports = writer_report_names(name), guardian_report_names(name)
    session = {'out': str(out), 'source': built['source'], 'started_utc': stamp(), 'seconds': seconds,
               'run': 'vaio-writer-trial', 'address': VAIO_ADDRESS, 'boot_sha256': want,
               'previous_sha256': previous, 'trial': slots['trial'],
               'fallback_install_record': installed.get('fallback_install_record')}
    save(machine_state(name)/'session.json', session)
    say(f'{name}: starting the writer with authority withheld; it must refuse before A1 and return to the guardian ({out})')
    forget_report(name)
    command = dross_ssh(name, 'reboot')
    try:
        result = subprocess.run(command, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=30)
        said = result.stdout + result.stderr + f'exit {result.returncode}'
    except subprocess.TimeoutExpired:
        said = 'no end in 30 s (the machine switches off before Dropbear closes the connection)'
    (out/'end-request.log').write_text(shlex.join(command)+'\n'+said+'\n')
    deadline, trial_uptime = time.monotonic() + VAIO_START_LIMIT, None
    filename = fields = first_report = error = None
    while time.monotonic() < deadline:
        time.sleep(5)
        live = vaio_state(name)
        if live is not None and live['slots'] is None:
            try:
                new = writer_report_names(name) - writer_reports
                if not new:
                    continue
                if len(new) != 1:
                    raise SystemExit(f'expected one new writer report, found {len(new)}')
                filename, fields, first_report = read_writer_report(name, new.pop(), out)
            except SystemExit as failure:
                error = str(failure)
                break
            trial_uptime = live['uptime']
            break
        if live is not None and live['slots'] is not None:
            error = f'writer trial was not observed before slot {live["slots"]["slot"]} returned'
            break
    if trial_uptime is None and error is None:
        error = 'writer trial did not become observable before its cold-cycle/watchdog bound'
    if error is None:
        session.update(writer_report=filename, writer=fields, trial_seen_utc=stamp())
        save(machine_state(name)/'session.json', session)
        say(f'{name}: exact refusal report {filename} is durable; waiting for resident guardian return')
        try:
            state, seconds_to_previous = vaio_new_start(
                name, {'uptime': trial_uptime, 'slots': None}, VAIO_TRIAL_LIMIT,
                f'the writer trial has not cold-cycled to the guardian (evidence: {out}).', every=5, stale=None)
        except SystemExit as failure:
            state, seconds_to_previous, error = None, None, str(failure)
    else:
        state, seconds_to_previous = None, None
    slots = state and state['slots']
    if error is None and not safe_qualification_state(state, previous):
        error = f'cold-cycle did not restore exact resident guardian {previous[:12]}'
    guardian_filename = guardian_fields = None
    if error is None:
        try:
            _, _, reread = read_writer_report(name, filename, out, copy='writer-report-reread.txt')
            if reread != first_report:
                raise SystemExit('durable writer report changed between exact reads')
            new_guardians = guardian_report_names(name) - guardian_reports
            if len(new_guardians) != 1:
                raise SystemExit(f'expected one fresh resident guardian report, found {len(new_guardians)}')
            guardian_filename, guardian_fields, _ = read_guardian_report(
                name, new_guardians.pop(), 'resident', out, copy='resident-guardian-report.txt')
            if (guardian_fields.get('guardian_slot') != 'previous'
                    or guardian_fields.get('rollback_action') != 'none-stock'):
                raise SystemExit('resident guardian did not return on previous with stock CMS')
        except SystemExit as failure:
            error = str(failure)
    vaio_logs(name, out)
    if error is None:
        sys.path.insert(0, str(STABILITY))
        import desktop_ready
        log = (out/'kernel.1.log').read_text(errors='replace') if (out/'kernel.1.log').exists() else ''
        ready, problems = desktop_ready.readiness(log, built['source'])
        if not ready:
            error = 'writer trial desktop was not ready before watchdog: ' + '; '.join(problems)
    safe = safe_qualification_state(state, previous)
    save(out/'result.json', {'phase': 'finished', 'status': 'pass' if error is None else 'fail',
                             'safe_to_release': safe, 'error': error, 'slots': slots,
                             'writer_report': filename, 'writer': fields,
                             'guardian_report': guardian_filename, 'guardian': guardian_fields,
                             'trial_observed_uptime_seconds': round(trial_uptime or 0),
                             'cold_cycle_return_seconds': seconds_to_previous and round(seconds_to_previous),
                             'finished_utc': stamp()})
    if safe:
        fallback_record = session.get('fallback_install_record')
        if fallback_record:
            save(machine_state(name)/'installed.json', fallback_record)
        (machine_state(name)/'session.json').unlink(missing_ok=True)
    if error:
        suffix = '' if safe else ' Session custody is retained; run status/stop to reconcile the machine.'
        raise SystemExit(f'{name}: writer qualification failed: {error}. Evidence: {out}.{suffix}')
    say(f'{name}: writer refusal passed; no A1 or flash write occurred and resident guardian proved stock ({out})')


def run_vaio_writer_authorized(name, built, seconds):
    """Consume one authorization, require the fixed candidate readback, then
    retain custody until the previous resident guardian proves stock restored."""
    installed = installed_vaio_build(name, built)
    out = session_dir(name)/stamp()
    out.mkdir(parents=True)
    before = vaio_state(name)
    if before is None:
        raise SystemExit(vaio_unreachable(name, installed.get('out')))
    slots, want = before['slots'], installed['boot_sha256']
    if (before.get('updating') or slots is None or slots['slot'] == 'trial' or not slots['trial']
            or slots['rollback'] or slots['trial'] != installed.get('trial')
            or next_image(slots) != want or not slots['previous']):
        raise SystemExit(f'{name}: authorized writer is not the exact next armed trial')
    power = vaio_power_safe(name)
    previous = slots['previous'][1]
    guardian_build_path = STATE/'vaio-cms-guardian/build.json'
    guardian_built = json.loads(guardian_build_path.read_text()) if guardian_build_path.exists() else {}
    fallback_record = installed.get('fallback_install_record')
    if (installed.get('authorization') != VAIO_AUTHORIZATION or installed.get('authorization_consumed') is not True
            or not installed.get('authorization_consumed_utc')
            or installed.get('previous_sha256') != previous or installed.get('fallback_sha256') != previous
            or installed.get('fallback_target') != 'vaio-cms-guardian'
            or installed.get('fallback_source') != guardian_built.get('source')
            or guardian_built.get('image', {}).get('artifacts', {}).get('boot.bin', {}).get('sha256') != previous
            or not installed.get('fallback_guardian_report') or not isinstance(fallback_record, dict)
            or fallback_record.get('target') != 'vaio-cms-guardian'
            or fallback_record.get('method') != 'vaio-dross'
            or fallback_record.get('source') != guardian_built.get('source')
            or fallback_record.get('boot_sha256') != previous):
        raise SystemExit(f'{name}: authorization or exact resident fallback receipt is missing')
    writer_reports, guardian_reports = writer_report_names(name), guardian_report_names(name)
    session = {'out': str(out), 'source': built['source'], 'started_utc': stamp(), 'seconds': seconds,
               'run': 'vaio-writer-authorized', 'address': VAIO_ADDRESS, 'boot_sha256': want,
               'previous_sha256': previous, 'trial': slots['trial'], 'authorization': VAIO_AUTHORIZATION,
               'authorization_consumed_utc': installed.get('authorization_consumed_utc'),
               'writer_reports_before': sorted(writer_reports),
               'guardian_reports_before': sorted(guardian_reports), 'power_before_reboot': power,
               'fallback_install_record': installed.get('fallback_install_record')}
    save(machine_state(name)/'session.json', session)
    update_vaio_authorization(
        name, 'trial-staged', 'boot-requested',
        require={'boot_sha256': want, 'trial': slots['trial'], 'previous_sha256': previous,
                 'consumed_utc': installed['authorization_consumed_utc']},
        boot_requested_utc=stamp(), power_before_reboot=power)
    say(f'{name}: starting the one authorized normal-sector write; custody remains held through stock restoration ({out})')
    forget_report(name)
    command = dross_ssh(name, 'reboot')
    try:
        result = subprocess.run(command, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=30)
        said = result.stdout + result.stderr + f'exit {result.returncode}'
    except subprocess.TimeoutExpired:
        said = 'no end in 30 s (the machine switches off before Dropbear closes the connection)'
    (out/'end-request.log').write_text(shlex.join(command)+'\n'+said+'\n')
    deadline, trial_uptime = time.monotonic() + VAIO_START_LIMIT, None
    filename = fields = first_report = error = None
    while time.monotonic() < deadline:
        time.sleep(5)
        live = vaio_state(name)
        if live is not None and live['slots'] is None:
            try:
                new = writer_report_names(name) - writer_reports
                if not new:
                    continue
                if len(new) != 1:
                    raise SystemExit(f'expected one new authorized writer report, found {len(new)}')
                filename, fields, first_report = read_writer_report(
                    name, new.pop(), out, authorized=True)
            except SystemExit as failure:
                error = str(failure)
                break
            trial_uptime = live['uptime']
            break
        if live is not None and live['slots'] is not None:
            error = f'authorized writer was not observed before slot {live["slots"]["slot"]} returned'
            break
    if trial_uptime is None and error is None:
        error = 'authorized writer did not produce its exact durable candidate receipt before the reset bound'
    if error is None:
        session.update(writer_report=filename, writer=fields, trial_seen_utc=stamp())
        save(machine_state(name)/'session.json', session)
        say(f'{name}: candidate sector readback is exact; waiting for resident guardian to restore stock')
        try:
            state, seconds_to_previous = vaio_new_start(
                name, {'uptime': trial_uptime, 'slots': None}, VAIO_TRIAL_LIMIT,
                f'the authorized writer has not cold-cycled to the resident guardian (evidence: {out}).',
                every=5, stale=None)
        except SystemExit as failure:
            state, seconds_to_previous, error = None, None, str(failure)
    else:
        state, seconds_to_previous = None, None
    slots = state and state['slots']
    if error is None and not safe_qualification_state(state, previous):
        error = f'cold-cycle did not restore exact resident guardian {previous[:12]}'
    guardian_filename = guardian_fields = None
    if error is None:
        try:
            _, _, reread = read_writer_report(
                name, filename, out, copy='writer-report-reread.txt', authorized=True)
            if reread != first_report:
                raise SystemExit('durable authorized writer report changed between exact reads')
            new_guardians = guardian_report_names(name) - guardian_reports
            if len(new_guardians) != 1:
                raise SystemExit(f'expected one fresh resident guardian report, found {len(new_guardians)}')
            guardian_filename, guardian_fields, _ = read_guardian_report(
                name, new_guardians.pop(), 'resident', out, copy='resident-guardian-report.txt',
                expected_action='stock-restored')
            session.update(guardian_report=guardian_filename, guardian=guardian_fields)
            save(machine_state(name)/'session.json', session)
        except SystemExit as failure:
            error = str(failure)
    vaio_logs(name, out)
    if error is None:
        sys.path.insert(0, str(STABILITY))
        import desktop_ready
        log = (out/'kernel.1.log').read_text(errors='replace') if (out/'kernel.1.log').exists() else ''
        ready, problems = desktop_ready.readiness(log, built['source'])
        if not ready:
            error = 'authorized writer desktop was not ready before watchdog: ' + '; '.join(problems)
    safe = bool(safe_qualification_state(state, previous)
                and guardian_fields and guardian_fields.get('rollback_action') == 'stock-restored')
    save(out/'result.json', {'phase': 'finished', 'status': 'pass' if error is None else 'fail',
                             'safe_to_release': safe, 'error': error, 'slots': slots,
                             'writer_report': filename, 'writer': fields,
                             'guardian_report': guardian_filename, 'guardian': guardian_fields,
                             'trial_observed_uptime_seconds': round(trial_uptime or 0),
                             'cold_cycle_return_seconds': seconds_to_previous and round(seconds_to_previous),
                             'finished_utc': stamp()})
    if safe:
        update_vaio_authorization(
            name, 'boot-requested', 'completed-stock-restored',
            require={'boot_sha256': want, 'trial': session['trial'], 'previous_sha256': previous,
                     'consumed_utc': session['authorization_consumed_utc']},
            completed_utc=stamp(),
            writer_report=filename, guardian_report=guardian_filename)
        fallback_record = session.get('fallback_install_record')
        if fallback_record:
            save(machine_state(name)/'installed.json', fallback_record)
        (machine_state(name)/'session.json').unlink(missing_ok=True)
    if error:
        raise SystemExit(f'{name}: authorized write failed or is not yet reconciled: {error}. Evidence: {out}. '
                         'Controller custody is retained; do not retry the authorization.')
    say(f'{name}: candidate booted normally and resident guardian restored exact stock ({out})')


def vaio_desktop_ready(name, source, out):
    """Check this boot's ring, not an earlier session's log on the data disk. A slot can be
    confirmed before the launcher actually starts its first application."""
    sys.path.insert(0, str(STABILITY))
    import desktop_ready
    deadline = time.monotonic() + 90
    while True:
        # Older VAIO images have BusyBox but not /usr/bin/kmsg. Use a bounded reader on those.
        answer = dross_command(name, 'if test -x /usr/bin/kmsg; then /usr/bin/kmsg; else '
                               'cat /dev/kmsg & p=$!; sleep 3; kill "$p" 2>/dev/null; wait "$p"; true; fi', timeout=20)
        problems = ['cannot read the current kernel log']
        if answer and answer[0] == 0:
            (out/'desktop.log').write_text(answer[1])
            ready, problems = desktop_ready.readiness(answer[1], source)
            if ready:
                return
        if any(p.startswith('failed:') for p in problems) or time.monotonic() >= deadline:
            raise SystemExit(f'{name}: the installed slot booted but the desktop is not ready: '
                             f'{"; ".join(problems)}. Session kept for inspection: {out}')
        time.sleep(3)


def run_vaio_dross(name, built, seconds):
    """Restarts the VAIO into the installed build and returns once it has booted OK and boot-update has confirmed it
    (a trial) or reports it as the boot image. Refuses unless the next start loads the installed build. SECONDS is
    recorded only."""
    installed = installed_vaio_build(name, built)
    out = session_dir(name)/stamp()
    out.mkdir(parents=True)
    before = vaio_state(name)
    if before is None:
        raise SystemExit(vaio_unreachable(name, installed.get('out')))
    if before.get('updating'):
        raise SystemExit(f'{name}: boot-update still has a staged image. Refusing to restart.')
    slots = before['slots']
    want = installed['boot_sha256']
    if slots is None or next_image(slots) != want:
        found = 'no slots report (a kit, or not from D:)' if slots is None else f'{(next_image(slots) or "nothing")[:12]}'
        raise SystemExit(f'{name}: the next start would load {found}, not the installed {built["source"][:12]} '
                         f'(boot.bin {want[:12]}): something else was installed since. Run: cargo xtask install {name}')
    if slots['trial'] and slots['trial'] != installed.get('trial'):
        raise SystemExit(f'{name}: the armed trial is not the trial recorded by this target\'s install. Refusing restart.')
    guardian_mode = ('resident' if target_config(name).get('args') == ['--cms-rollback-guard', 'resident'] else None)
    reports = guardian_report_names(name) if guardian_mode else None
    session = {'out': str(out), 'source': built['source'], 'started_utc': stamp(), 'seconds': seconds,
               'run': 'vaio-dross', 'address': VAIO_ADDRESS, 'boot_sha256': want, 'trial': slots['trial']}
    save(machine_state(name)/'session.json', session)
    say(f'{name}: restarting the VAIO into {built["source"][:12]}'+(' (its trial start)' if slots['trial'] else '')+f' ({out})')
    state, seconds_to_ssh = vaio_restart(name, out, before)
    started, gone = time.monotonic(), False
    while state['slots']['slot'] == 'trial' and state['slots']['trial'] and 'not confirmed' not in state['result']:
        if time.monotonic()-started > VAIO_CONFIRM_LIMIT:
            break
        time.sleep(5)
        now = vaio_state(name)
        if now is None or now['uptime'] < state['uptime']:
            # Going down unconfirmed: boot-update's restart after a trial that never booted OK, or the watchdog's. A
            # reading taken across the restart can come from the next start before its boot-update has rewritten the
            # report and result, still the trial's: STATE stays the trial's own last reading.
            gone = True
            break
        state = now
    slots = state['slots']
    save(out/'slots.json', slots)
    ok = slots['slot'] in ('trial', 'boot') and not slots['trial'] and slots['boot'] and slots['boot'][1] == want
    if not ok and slots['slot'] == 'trial':
        # Init never reported booted OK: boot-update restarts the machine (the watchdog, if the trial hangs), and GRUB
        # starts the previous image.
        say(f'{name}: the trial never booted OK ({state["result"] or "Dross went away unconfirmed"}); waiting for its '
            'restart into the previous image')
        if not gone:
            vaio_logs(name, out)
        state, _ = vaio_restart_by_watchdog(name, out, state)
        slots = state['slots']
    if not ok:
        vaio_logs(name, out)
        save(out/'result.json', {'phase': 'finished', 'error': 'trial failed', 'slots': slots, 'result': state['result'],
                                 'finished_utc': stamp()})
        (machine_state(name)/'session.json').unlink(missing_ok=True)
        raise SystemExit(f'{name}: {built["source"][:12]} did not boot OK: the VAIO is back on its {slots["slot"]} image '
                         f'({(next_image(slots) or "none")[:12]}). boot-update: {state["result"]}. Logs, the failed '
                         f'start\'s kernel log among them (kernel.1.log): {out}')
    vaio_desktop_ready(name, built['source'], out)
    if guardian_mode:
        try:
            filename, fields, _ = read_new_guardian_report(name, reports, guardian_mode, out)
        except SystemExit as failure:
            raise SystemExit(f'{name}: the resident guardian booted, but its durable stock report failed validation: '
                             f'{failure}. Session kept for inspection: {out}')
        session['guardian_report'] = filename
        session['guardian'] = fields
        if fields.get('guardian_slot') != slots['slot']:
            raise SystemExit(f'{name}: resident guardian report slot {fields.get("guardian_slot")!r} does not match '
                             f'the settled boot slot {slots["slot"]!r}. Session kept for inspection: {out}')
    session['ready_seconds'] = round(seconds_to_ssh + time.monotonic()-started)
    save(machine_state(name)/'session.json', session)
    say(f'{name}: ready, running {built["source"][:12]} ({state["result"] or "the boot image"}), '
        f'{session["ready_seconds"]} s after the reboot. ssh: {shlex.join(dross_ssh(name))}. End it with: '
        f'cargo xtask stop {name}')


def vaio_restart_by_watchdog(name, out, before):
    """Waits for the machine to start again by itself after a trial that never booted OK (boot-update's restart, or the
    watchdog GRUB armed for the trial) and Dross to answer. The restart may already be over: the new start is the one
    up for less than BEFORE (the trial's last reading), and its report isn't removed first (one removed after "not
    confirmed" could be the next start's, written as it started); until that start's boot-update rewrites it, it is
    still the trial's, which isn't taken."""
    return vaio_new_start(name, before, VAIO_TRIAL_LIMIT, 'the trial never booted OK and the machine has not come back '
                          f'on the previous image (logs: {out}).', every=10, stale=before['slots'])


def run_vaio_q800_probe(name, built, seconds):
    """Diagnostic-only S4 probe through the netboot agent. It never reports the guest desktop ready: there is no
    verified guest readiness channel in the pinned runtime yet, so it retains evidence and fails closed."""
    module = q800_probe()
    out = session_dir(name)/stamp()
    try:
        result = module.run_probe(built, STATE/name, machine_state(name), out, seconds,
                                  log=lambda line: say(f'{name}: {line}'))
    except module.ProbeError as error:
        raise SystemExit(f'{name}: {error}')
    if not result.get('ready'):
        raise SystemExit(f'{name}: diagnostic-only S4 probe did not verify guest app readiness '
                         f'({result.get("error")}). Evidence: {out}')
    raise SystemExit(f'{name}: diagnostic-only target reached readiness unsupervised; refusing to claim an '
                     f'interactive desktop (evidence: {out})')


def stop_vaio_dross(name, session):
    """A shell's reboot over SSH, then waits for Dross to come back from the installed build (boot-update's report)."""
    out = Path(session['out'])
    before = vaio_state(name)
    if before is None:
        save(out/'result.json', {'phase': 'finished', 'reboot_sent': False, 'error': 'Dross did not answer on SSH',
                                 'safe_to_release': False,
                                 'finished_utc': stamp()})
        raise SystemExit(vaio_unreachable(name)+' Session custody is retained until the installed image is proven.')
    if before.get('updating'):
        raise SystemExit(f'{name}: boot-update still has a staged image. Refusing to restart.')
    say(f'{name}: reboot sent over SSH; waiting for Dross from the installed build')
    try:
        state, away = vaio_restart(name, out, before)
        error = None
    except SystemExit as stopped:
        state, away, error = None, None, str(stopped)
    slots = state and state['slots']
    safe = bool(error is None and state is not None and not state.get('updating') and slots
                and slots['slot'] == 'boot' and not slots['trial'] and not slots['rollback']
                and next_image(slots) == session['boot_sha256'])
    if error is None and not safe:
        found = 'no settled slot' if not slots else f'{slots["slot"]} slot, next {(next_image(slots) or "none")[:12]}'
        error = f'the VAIO came back in an unsettled or different state ({found}), not the installed boot image'
    save(out/'session.json', session)
    save(out/'result.json', {'phase': 'finished', 'reboot_sent': True, 'dross_answered': state is not None,
                             'slots': slots, 'away_seconds': away and round(away), 'error': error,
                             'safe_to_release': safe,
                             'guardian_report': session.get('guardian_report'), 'guardian': session.get('guardian'),
                             'finished_utc': stamp()})
    if safe:
        (machine_state(name)/'session.json').unlink(missing_ok=True)
    if error:
        raise SystemExit(f'{name}: {error}. Session custody is retained until the installed image is proven.')
    say(f'{name}: stopped; Dross is back from the installed build ({slots["slot"]} image) {away:.0f} s after the reboot')


def safe_qualification_state(state, previous):
    """The only machine state that releases qualification custody."""
    slots = state and state['slots']
    return bool(state and not state.get('updating') and slots
                and slots['slot'] == 'previous' and not slots['trial'] and not slots['rollback']
                and next_image(slots) == previous
                and state['result'].startswith('trial failed: stage 1 went back to the previous image'))


def reconcile_vaio_guardian_qualify(name, session):
    """Release a failed qualification controller only after the exact previous
    image is independently visible and no trial remains armed."""
    out = Path(session['out'])
    state = vaio_state(name)
    slots = state and state['slots']
    previous = session['previous_sha256']
    slot_safe = safe_qualification_state(state, previous)
    if not slot_safe:
        raise SystemExit(f'{name}: qualification custody remains: the exact previous image {previous[:12]} with '
                         f'no trial is not proven. {vaio_unreachable(name)}')
    if session.get('run') == 'vaio-writer-authorized':
        guardian_fields = None
        try:
            names = guardian_report_names(name)
            candidate = session.get('guardian_report')
            if candidate is None:
                fresh = names - set(session.get('guardian_reports_before', ()))
                if len(fresh) == 1:
                    candidate = fresh.pop()
            if candidate in names:
                _, guardian_fields, _ = read_guardian_report(
                    name, candidate, 'resident', out,
                    copy='resident-guardian-report-reconciled.txt', expected_action='stock-restored')
                session.update(guardian_report=candidate, guardian=guardian_fields)
                save(machine_state(name)/'session.json', session)
        except SystemExit:
            guardian_fields = None
        if guardian_fields is None:
            raise SystemExit(f'{name}: the resident slot returned, but exact stock-restoration evidence is absent. '
                             'Authorized-write custody remains; do not retry.')
    vaio_logs(name, out)
    result_path = out/'result.json'
    result = json.loads(result_path.read_text()) if result_path.exists() else {}
    result.update(phase='finished', status='fail', safe_to_release=True, slots=slots,
                  reconciled_utc=stamp())
    save(result_path, result)
    if session.get('run') == 'vaio-writer-authorized':
        try:
            update_vaio_authorization(
                name, 'boot-requested', 'reconciled-stock-restored',
                require={'boot_sha256': session['boot_sha256'], 'trial': session['trial'],
                         'previous_sha256': previous,
                         'consumed_utc': session['authorization_consumed_utc']},
                reconciled_utc=stamp(),
                guardian_report=session.get('guardian_report'))
        except SystemExit as error:
            raise SystemExit(f'{name}: stock was restored, but the authorization receipt could not be reconciled: '
                             f'{error}. Custody remains.') from error
    if session.get('run') in ('vaio-writer-trial', 'vaio-writer-authorized') \
            and session.get('fallback_install_record'):
        save(machine_state(name)/'installed.json', session['fallback_install_record'])
    (machine_state(name)/'session.json').unlink(missing_ok=True)
    say(f'{name}: qualification failure reconciled; exact previous image {previous[:12]} is running ({out})')


@serialized_machine_control
def vaio_to_xp(name):
    """Restarts the VAIO from its Dross into Windows XP once, for a kit (vaio/xp.py boot) or anything else XP does:
    boot-update marks the slots for it (boot-slots' other_once), GRUB's next start is XP's entry, and every start
    after that GRUB's default again (`xp.py restart` from XP, or a kit's run, comes back). Returns once XP answers.
    A session `run` started on the resident Dross ends with that restart, recorded as gone to XP: no `stop` first."""
    session = active_session(name)
    if session and session.get('run') != 'vaio-dross':
        raise SystemExit(f'{name} is running a session; cargo xtask stop {name} first')
    state = vaio_state(name)
    if state is None:
        raise SystemExit(vaio_unreachable(name))
    if state.get('updating'):
        raise SystemExit(f'{name}: boot-update still has a staged image. Wait for the result and slots report; '
                         'do not restart or replace it. Nothing was sent.')
    slots = state['slots']
    if slots is None:
        raise SystemExit(f'{name}: Dross answers but is not running from D:\'s boot slots (a kit?); choose XP in GRUB\'s '
                         'menu at the machine')
    if slots['slot'] == 'trial' and slots['trial']:
        raise SystemExit(f'{name}: the running start is a trial boot-update has not confirmed; restarting boot-update '
                         'now would confirm it without its own booted OK. Wait for it to settle.')
    update = f'{vaio_staging()}/.dross-boot/update'
    answer = dross_command(name, f'mkdir -p {update} && rm -f {update}/result && echo xp > {update}/other-once && sync '
                                 '&& initctl restart boot-update')
    if answer is None or answer[0] != 0:
        raise SystemExit(f'{name}: could not ask boot-update for XP once: {answer}')
    started, result = time.monotonic(), ''
    while not result.startswith(('other once', 'failed other once')):
        if time.monotonic()-started > 120:
            raise SystemExit(f'{name}: boot-update did not mark the slots for XP within 2 minutes ({result!r})')
        time.sleep(3)
        answer = dross_command(name, f'cat {update}/result 2>/dev/null; true')
        result = answer[1].strip() if answer else ''
    if not result.startswith('other once'):
        raise SystemExit(f'{name}: boot-update: {result}')
    say(f'{name}: boot-update: {result}; restarting' + (' (this ends the running session)' if session else ''))
    # Timed from the reboot sent: its SSH session may not end before the machine is off.
    started = time.monotonic()
    try:
        subprocess.run(dross_ssh(name, 'reboot'), stdin=subprocess.DEVNULL, capture_output=True, timeout=30)
    except subprocess.TimeoutExpired:
        pass
    if session:
        save(Path(session['out'])/'result.json', {'phase': 'finished', 'reboot_sent': True, 'ended_by': 'to XP once',
                                                  'went_to': 'xp', 'boot_update': result, 'finished_utc': stamp()})
        (machine_state(name)/'session.json').unlink(missing_ok=True)
    while not xp_telnet_answers():
        if time.monotonic()-started > VAIO_BACK_LIMIT:
            raise SystemExit(f'{name}: XP does not answer {VAIO_BACK_LIMIT // 60} minutes after the restart. '
                             + vaio_unreachable(name))
        time.sleep(5)
    say(f'{name}: XP answers on the cable, {time.monotonic()-started:.0f} s after the restart')


def session_ssh(name):
    """An ssh command line for the running session's machine, as root with the image's own client key."""
    import re
    session = active_session(name)
    if not session:
        raise SystemExit(f'{name} is not running; start it with: cargo xtask run {name}')
    out = Path(session['out'])
    found = re.findall(r'netd: DHCP bound (\d+\.\d+\.\d+\.\d+)/', (out/'run/uart.log').read_text(errors='replace'))
    key = out/'ssh-client'
    if not found or not key.exists():
        raise SystemExit(f'{name}: no address or key for the running session in {out}')
    return ['ssh', '-i', str(key), '-o', 'BatchMode=yes', '-o', 'ConnectTimeout=10', '-o', 'StrictHostKeyChecking=no',
            '-o', f'UserKnownHostsFile={out}/known_hosts', f'root@{found[-1]}']


def install_disk_tools(name, built):
    """Six's developer tools onto the running machine's data disk, /disk/tools: what Five's image keeps on its disk
    rather than in RAM. Unpacked beside the old ones and swapped in whole; nothing is sent if the same tools are there."""
    machine = session_ssh(name)
    host, directory = built['directory'].split(':', 1)
    tools = json.loads(subprocess.check_output(['ssh', host, f'cat {shlex.quote(directory)}/disk-tools.json']))
    mark = '/disk/tools/.dross-tools-sha256'
    there = subprocess.run(machine + [f'cat {mark} 2>/dev/null'], capture_output=True, text=True).stdout.strip()
    if there == tools['sha256']:
        say(f'{name}: /disk/tools already holds these tools ({tools["sha256"][:12]})')
        return
    say(f'{name}: sending {tools["bytes"] >> 20} MiB of tools ({tools["files"]} files) to /disk/tools')
    unpack = ('set -e; rm -rf /disk/.tools-new; mkdir /disk/.tools-new; tar -xf - -C /disk/.tools-new; '
              'test -x /disk/.tools-new/tools/wrappers/cargo; n=$(find /disk/.tools-new/tools | wc -l); echo "files $n"; '
              f'[ "$n" -ge {tools["files"]} ] || {{ rm -rf /disk/.tools-new; echo "short: $n" >&2; exit 3; }}; '
              f'echo {tools["sha256"]} > /disk/.tools-new/tools/.dross-tools-sha256; '
              'rm -rf /disk/.tools-old; if [ -e /disk/tools ]; then mv /disk/tools /disk/.tools-old; fi; '
              'mv /disk/.tools-new/tools /disk/tools; rm -rf /disk/.tools-new /disk/.tools-old; sync')
    sender = subprocess.Popen(['ssh', host, f'cat {shlex.quote(tools["archive"])}'], stdout=subprocess.PIPE)
    result = subprocess.run(machine + [unpack], stdin=sender.stdout, capture_output=True, text=True)
    sender.stdout.close()
    if sender.wait() or result.returncode:
        raise SystemExit(f'{name}: installing the tools failed, the old ones (if any) left in place: '
                         f'{result.stderr.strip() or result.stdout.strip()}')
    count = int(result.stdout.split()[-1])
    say(f'{name}: /disk/tools holds the tools ({count} paths); their commands are in /usr/local/bin from the next image')
    save(STATE/name/'installed.json', {'tools_sha256': tools['sha256'], 'installed_utc': stamp()})


def installed_record(name):
    path = machine_state(name)/'installed.json'
    return json.loads(path.read_text()) if path.exists() else None


def latest_safe_session(target, source, boot_sha256):
    """Latest finished resident guardian receipt for one exact build and image."""
    root = machine_state(target)/'sessions'
    for out in sorted(root.glob('*'), reverse=True):
        result_path = out/'result.json'
        session_path = out/'session.json'
        if not result_path.exists() or not session_path.exists():
            continue
        try:
            result, session = json.loads(result_path.read_text()), json.loads(session_path.read_text())
        except (OSError, ValueError):
            continue
        if (result.get('phase') == 'finished' and result.get('safe_to_release') is True
                and session.get('source') == source and session.get('boot_sha256') == boot_sha256
                and session.get('guardian_report') and session.get('guardian', {}).get('guardian_mode') == 'resident'
                and session.get('guardian', {}).get('rollback_action') == 'none-stock'):
            return session
    return None


def latest_safe_guardian_result(target, source, boot_sha256):
    """Use the newest completed physical result for the current resident guardian.

    A later unsafe or incomplete result supersedes an older receipt; an old clean
    guardian run cannot authorize a write after a newer failed experiment.
    """
    root = machine_state(target)/'sessions'
    sessions = sorted(root.glob('*'), reverse=True)
    if not sessions or not (sessions[0]/'result.json').exists():
        return None
    out = sessions[0]
    try:
        result = json.loads((out/'result.json').read_text())
    except (OSError, ValueError):
        return None
    slots, guardian = result.get('slots') or {}, result.get('guardian') or {}
    boot = slots.get('boot')
    report = out/'resident-guardian-report.txt'
    if not report.exists():
        report = out/'guardian-report.txt'
    try:
        nonce = VAIO_GUARDIAN_REPORT.fullmatch(result.get('guardian_report', '')).group(1)
        validated = validate_guardian_report(report.read_text(), 'resident', nonce, 'none-stock')
    except (AttributeError, OSError, UnicodeError, ValueError):
        return None
    if (result.get('phase') == 'finished' and result.get('status') == 'pass'
            and result.get('safe_to_release') is True and boot and boot[1] == boot_sha256
            and not slots.get('trial') and not slots.get('rollback')
            and guardian == validated):
        return {'out': str(out), 'source': source, 'boot_sha256': boot_sha256,
                'guardian_report': result['guardian_report'], 'guardian': guardian,
                'result': result}
    return None


def gpuq(machine, *args, timeout=30):
    return subprocess.run(['gpuq', '--on', machine, *map(str, args)], capture_output=True, text=True, timeout=timeout,
                          check=True)


def leased_install(name, built):
    """The installs that run inside a gpuq lease of the controller's own (the machine's other OS stays up and is what
    installs): requests and waits for the lease, runs `_install` inside `gpuq run`, releases once it reports the
    machine safe. A failed install that isn't safe keeps the lease (ownership.hold_unsafe) for a person to inspect."""
    sys.path.insert(0, str(STABILITY))
    import run_prepared
    out = STATE/name/'installs'/stamp()
    while out.exists():
        out = out.with_name(out.name+'x')
    out.mkdir(parents=True, mode=0o700)
    reply = json.loads(gpuq(name, '--json', 'request', f'cargo xtask install {name}: {built["source"][:12]}',
                            '--est', 20, '--owner', f'cargo xtask {name}').stdout)
    ticket = int(reply['ticket']['id'])
    save(out/'ticket.json', reply)
    say(f'{name}: waiting for gpuq ticket {ticket} ({out})')
    run_prepared.await_lease(name, ticket, out)
    say(f'{name}: installing {built["source"][:12]}')
    with (out/'install.log').open('wb') as log:
        subprocess.run(['gpuq', '--on', name, 'run', str(ticket), '--', sys.executable, Path(__file__).resolve(),
                        '_install', name, str(out)], stdout=log, stderr=subprocess.STDOUT, cwd=STABILITY)
    result = json.loads((out/'result.json').read_text()) if (out/'result.json').exists() else {}
    if not result.get('safe_to_release'):
        raise SystemExit(f'{name}: install failed and the machine is not known to be safe; ticket {ticket} is held. '
                         f'See {out}/install.log')
    gpuq(name, 'release', ticket, '-r', f'cargo xtask install {name} {built["source"][:12]}: {result.get("status")}')
    if result.get('status') != 'pass':
        raise SystemExit(f'{name}: install failed ({result.get("error")}); the machine was left as it was. '
                         f'See {out}/install.log')
    save(STATE/name/'installed.json', result['installed'])
    say(f'{name}: installed {built["source"][:12]}')


def install_worker(name, out):
    """`_install`, inside the gpuq run lease: the install itself, recorded in OUT/result.json."""
    out = Path(out)
    sys.path.insert(0, str(STABILITY))
    ticket = int(os.environ['GPUQ_TICKET'])
    built = last_build(name)
    image = built['image']['artifacts']['DROSS.EFI']
    path = built['directory']+'/DROSS.EFI'
    state = {'status': 'fail', 'safe_to_release': False, 'ticket': ticket, 'source': built['source']}
    try:
        if name == 'indite':
            import indite_install
            b = builder(name)
            receipt = indite_install.install(path, built['source'], image['sha256'], out/'install', ticket,
                                             builder=b['host'], loader_root=b['root']+'/loaders')
            save(out/'receipt.json', receipt)
            installed = {'receipt': str(out/'receipt.json')}
        else:
            import deck_install
            lock = os.open('/tmp/deck.lock', os.O_CREAT | os.O_RDWR, 0o600)
            try:
                fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
                config = deck_install.install(controller_input(name, 'deck-boot-target', 'boot-target.json'), path,
                                              built['source'], out/'install', ticket)
            finally:
                os.close(lock)
            save(out/'boot-config.json', config)
            installed = {'config': str(out/'boot-config.json')}
        state.update(status='pass', safe_to_release=True,
                     installed={**installed, 'source': built['source'], 'image_sha256': image['sha256'],
                                'out': str(out), 'installed_utc': stamp()})
    except BaseException as error:
        # The install tools change nothing until their checks pass, and undo a failed switch themselves; an SSH that
        # dropped mid-change (RemoteUncertain) is the one case nobody can call safe without looking.
        state.update(error=repr(error), safe_to_release=type(error).__name__ != 'RemoteUncertain')
        raise
    finally:
        save(out/'result.json', state)
        if not state['safe_to_release']:
            from ownership import hold_unsafe
            hold_unsafe(out, ticket)


def controller_input(name, kind, file):
    """A declared input the controller needs, from this machine's input store (DROSS_INPUT_STORE or
    ~/.cache/dross/inputs), copied by hash from the target's builder's store when it isn't there yet."""
    sys.path.insert(0, str(DROSS/'tools'))
    import pinned
    if kind not in target_config(name).get('controller_inputs', []):
        raise SystemExit(f'{name}: {kind} is not in its controller_inputs')
    digest = CONFIG['inputs'][kind]['files'][file]
    if not pinned.stored(digest).exists():
        b = builder(name)
        partial = pinned.store()/'sha256'/f'{digest}.{os.getpid()}.partial'
        partial.parent.mkdir(parents=True, exist_ok=True)
        source = b['input_store'] if local(b['host']) else f'{b["host"]}:{b["input_store"]}'
        subprocess.run(['scp', '-q', f'{source}/sha256/{digest}', partial], check=True)
        if pinned.file_sha256(partial) != digest:
            partial.unlink()
            raise SystemExit(f'{name}: {kind}/{file} from {b["host"]} has the wrong SHA-256')
        partial.replace(pinned.stored(digest))
    data = pinned.stored(digest).read_bytes()
    return json.loads(data) if file.endswith('.json') else data


def session_dir(name):
    return machine_state(name)/'sessions'


def session_files(session):
    out = Path(session['out'])
    ready, result = SESSION_FILES[session.get('run', 'five-desktop')]
    return out/ready, out/result


def active_session(name):
    path = machine_state(name)/'session.json'
    if not path.exists():
        return None
    session = json.loads(path.read_text())
    if session.get('run') == 'vm':
        return session if vm().alive(session) else None
    if session.get('run') in ('vaio-xp', 'vaio-dross', 'vaio-guardian-qualify', 'vaio-writer-trial',
                              'vaio-writer-authorized', 'vaio-q800-probe'):
        # The session is explicit custody. A failed qualification keeps it
        # until `stop` independently proves the previous image is safe.
        return session
    out = Path(session['out'])
    _, result = session_files(session)
    if result.exists():
        finished = json.loads(result.read_text())
        if finished.get('phase') == 'finished':
            # A failed hardware controller can finish while its outer guard still
            # owns the device. Keep STOP and status routed to that custody holder.
            return session if finished.get('safe_to_release') is False else None
    launch = out/'launch.json'
    pid = session.get('pid') or (json.loads(launch.read_text())['pid'] if launch.exists() else None)
    if pid:
        alive = subprocess.run(['ps', '-o', 'stat=', '-p', str(pid)], capture_output=True, text=True).stdout.strip()
        if not alive or alive.startswith('Z'):
            return None
    return session


def vm():
    """tools/vm_session.py: the sessions of targets whose run is "vm"."""
    sys.path.insert(0, str(DROSS/'tools'))
    import vm_session
    return vm_session


def q800_probe():
    """vaio/q800_probe.py: the VAIO Quadra S4 diagnostic probe's controller."""
    sys.path.insert(0, str(VAIO))
    import q800_probe
    return q800_probe


# The remote exit code reserved for a missing build *directory*. A missing parent, unreadable directory,
# dangling symlink, or missing member of a build raises an error; none is a reason to replace the image.
VM_BUILD_CHECK = """import os, stat, sys
path = sys.argv[1]
os.stat(os.path.dirname(path))
try:
    mode = os.lstat(path).st_mode
except FileNotFoundError:
    sys.exit(44)
if stat.S_ISLNK(mode):
    mode = os.stat(path).st_mode  # a dangling link is not a pruned build
if not stat.S_ISDIR(mode):
    sys.exit('not a build directory: '+path)
for name in sys.argv[2:]:
    member = os.stat(os.path.join(path, name))
    if not stat.S_ISREG(member.st_mode) or not member.st_size:
        sys.exit('not an image file: '+os.path.join(path, name))
"""


def vm_build_for_run(name, t, built):
    """A VM receipt may outlive KEEP builds on the builder. Rebuild only that exact pruned revision."""
    source = built.get('source', '')
    image = built['image']
    if (built.get('target') != name or image.get('platform') != t['image'] or image.get('source') != source
            or not re.fullmatch(r'[0-9a-f]{40}', source)):
        raise SystemExit(f'{name}: inconsistent VM build receipt (target or full source SHA)')
    host, directory = built['directory'].split(':', 1)
    kind = vm().KINDS[t['vm']['kind']]
    required = list(kind['files']) + (['ssh-client'] if t.get('ssh_key') else [])
    required.extend(f for f in kind.get('optional', []) if f in image['artifacts'])
    check = shlex.join(['python3', '-c', VM_BUILD_CHECK, directory, *required])
    rc = vm().on_host(host, check).returncode
    if rc == 0:
        return built
    if rc != 44:
        raise SystemExit(f'{name}: cannot check recorded build on {host} (status {rc})')
    config = builder(name)
    path = Path(directory)
    if (host != config['host'] or path.parent != Path(config['root'])/'builds'/name
            or not path.name.startswith(source[:12]+'-')):
        raise SystemExit(f'{name}: missing build outside its recorded revision on the builder: {directory}')
    say(f'{name}: the builder pruned {directory}; rebuilding recorded source {source[:12]}')
    return build(name, source)


def run_vm(name, t, built, seconds):
    built = vm_build_for_run(name, t, built)
    out = session_dir(name)/stamp()
    out.mkdir(parents=True)
    session = vm().start(name, t, built, seconds, out, CONFIG, DROSS, say)
    save(STATE/name/'session.json', session)
    say(f'{name}: booting on {session["host"]}; waiting for the launcher and its apps')
    ready = vm().wait_ready(name, session, out, say)
    if t.get('ssh_key'):
        session['ssh_key'] = vm().fetch_key(session, out)
    save(STATE/name/'session.json', session)
    app = 'Notepad' if session['kind'] == 'q800' else 'the terminal'
    evidence = f"the launcher listed the catalog's apps and started {app}"
    say(f'{name}: ready in {ready["boot_seconds"]} s, running {built["source"][:12]}; {evidence}. '
        f'It stays up for {seconds} s or until: cargo xtask stop {name}')
    say(vm().where(name, session))


@serialized_machine_control
def run_target(name, seconds):
    t = target_config(name)
    built = last_build(name)
    if active_session(name):
        raise SystemExit(f'{name} is already running; cargo xtask status {name}, or cargo xtask stop {name}')
    if t['run'] == 'vm':
        return run_vm(name, t, built, seconds)
    if t['run'] == 'vaio-xp':
        return run_vaio(name, built, seconds)
    if t['run'] == 'vaio-dross':
        return run_vaio_dross(name, built, seconds)
    if t['run'] == 'vaio-q800-probe':
        return run_vaio_q800_probe(name, built, seconds)
    if t['run'] == 'vaio-guardian-qualify':
        return run_vaio_guardian_qualify(name, built, seconds)
    if t['run'] == 'vaio-writer-trial':
        return run_vaio_writer_trial(name, built, seconds)
    if t['run'] == 'vaio-writer-authorized':
        return run_vaio_writer_authorized(name, built, seconds)
    if t['run'] not in SESSION_FILES:
        raise SystemExit(f'{name}: run method {t["run"]!r} is not implemented')
    out = session_dir(name)/stamp()
    out.parent.mkdir(parents=True, exist_ok=True)
    directory = built['directory']
    if t['run'] == 'five-desktop':
        command = [sys.executable, DROSS/'stability/five_desktop.py', 'start', '--source', built['source'],
                   '--kernel', directory+'/kernel.Image', '--bundle', directory+'/desktop.bundle',
                   '--seconds', str(seconds), '--out', out]
        if t.get('ssh_key'):
            host, path = directory.split(':', 1)
            key = out.parent/f'{out.name}.ssh-client'
            key.write_bytes(subprocess.check_output(['ssh', host, f'cat {shlex.quote(path)}/ssh-client']))
            key.chmod(0o600)
            command += ['--ssh-key', key]
        run(command, cwd=DROSS/'stability')
    elif t['run'] == 'hallow-ram':
        python = hallow_tools()/'venv/bin/python'   # the m1n1 proxy client's, with pyserial
        hallow_tools(chainloading=True)
        run([python, HALLOW/'platform_session.py', 'start', '--build', directory, '--source', built['source'],
             '--seconds', seconds, '--out', out], cwd=HALLOW)
    elif t['run'] == 'hoki-fastboot':
        local_dir = directory.split(':', 1)[1] if ':' in directory else directory
        run([sys.executable, DROSS/'watch/run_hoki.py', 'start', '--image', Path(local_dir)/'dross-hoki.img',
             '--out', out], cwd=DROSS)
    pid = None
    if t['run'] in ('indite-installed', 'deck-sd'):
        pid = start_installed(name, t, built, seconds, out)
    session = {'out': str(out), 'source': built['source'], 'started_utc': stamp(), 'seconds': seconds, 'run': t['run'],
               'pid': pid}
    save(STATE/name/'session.json', session)
    say(f'{name}: waiting for the gpuq lease and the desktop ({out})')
    (ready, result), last = session_files(session), 0
    while not ready.exists():
        if result.exists():
            state = json.loads(result.read_text())
            if state.get('phase') == 'finished':
                raise SystemExit(f'{name}: did not reach the desktop: {state.get("error") or state.get("status")}; '
                                 f'see {out}')
        if not active_session(name):
            log = out/'supervisor.log' if t['run'] in ('five-desktop', 'hallow-ram') else f'{out}.log'
            raise SystemExit(f'{name}: the run ended before the desktop was ready; see {log} and {out}')
        if time.monotonic()-last > 60:
            phase = json.loads(result.read_text()).get('phase') if result.exists() else 'waiting for the lease'
            say(f'{name}: {phase}')
            last = time.monotonic()
        time.sleep(3)
    say(f'{name}: ready, running {built["source"][:12]}. It stays up for {seconds} s or until: cargo xtask stop {name}')


def run_command(name, t, installed, seconds, out):
    """The command that runs an installed x86 target's session in the foreground until it has returned the machine to
    its other OS; it takes its own gpuq lease (never inside `gpuq run`)."""
    if t['run'] == 'indite-installed':
        return [sys.executable, STABILITY/'mac_installed.py', '--receipt', installed['receipt'], '--seconds', seconds,
                '--out', out]
    return [sys.executable, STABILITY/'deck_boot_target.py', installed['config'], 'dross', out,
            '--hold-seconds', seconds]


def start_installed(name, t, built, seconds, out):
    """Starts the session of a target that runs its installed image (indite, deck), detached, and returns its pid."""
    installed = installed_record(name)
    if not installed or installed.get('source') != built['source']:
        raise SystemExit(f'{name}: the last build ({built["source"][:12]}) is not installed; run: cargo xtask install {name}')
    if not 1 <= seconds <= 72000:
        raise SystemExit(f'{name}: --seconds must be 1..72000 (20 hours) for an installed run')
    command = [str(c) for c in run_command(name, t, installed, seconds, out)]
    if sys.platform == 'darwin':
        command = ['caffeinate', '-is', *command]
    with out.parent.joinpath(out.name+'.log').open('xb') as log:
        child = subprocess.Popen(command, stdin=subprocess.DEVNULL, stdout=log, stderr=subprocess.STDOUT,
                                 start_new_session=True, cwd=STABILITY)
    return child.pid


@serialized_machine_control
def stop(name):
    target_config(name)
    session = active_session(name)
    if not session:
        say(f'{name}: not running')
        return
    out = Path(session['out'])
    if session.get('run') == 'vaio-xp':
        stop_vaio(name, session)
        return
    if session.get('run') == 'vaio-dross':
        stop_vaio_dross(name, session)
        return
    if session.get('run') == 'vaio-q800-probe':
        module = q800_probe()
        try:
            result = module.stop(session, machine_state(name)/'session.json',
                                 log=lambda line: say(f'{name}: {line}'))
        except module.ProbeError as error:
            raise SystemExit(f'{name}: {error}')
        say(f'{name}: diagnostic probe reconciled: VAIO is back at netboot; '
            f'NOT a graceful stop ({result["error"]})')
        return
    if session.get('run') == 'vaio-guardian-qualify':
        return reconcile_vaio_guardian_qualify(name, session)
    if session.get('run') == 'vaio-writer-trial':
        return reconcile_vaio_guardian_qualify(name, session)
    if session.get('run') == 'vaio-writer-authorized':
        return reconcile_vaio_guardian_qualify(name, session)
    if session.get('run') == 'vm':
        state = vm().stop(name, session, say)
        method = vm().KINDS[session['kind']]['end']
        end = {'qmp': 'clean end', 'q800-drain': 'checked disk shutdown'}.get(method, 'clean end through powerd')
        say(f'{name}: stopped ({state.get("status")}; {end}: {state.get("clean_end")}; '
            f'{state.get("end_request") or state.get("stop_reason")})')
        return
    method = session.get('run', 'five-desktop')
    if method == 'five-desktop':
        run([sys.executable, DROSS/'stability/five_desktop.py', 'stop', '--out', out], cwd=DROSS/'stability')
    elif method == 'hallow-ram':
        run([sys.executable, HALLOW/'platform_session.py', 'stop', '--out', out], cwd=HALLOW)
    elif method == 'hoki-fastboot':
        run([sys.executable, DROSS/'watch/run_hoki.py', 'stop', '--out', out], cwd=DROSS)
    else:
        # indite: run_prepared.py and mac_run.py watch OUT/STOP (the run's parent); the Deck's hold watches OUT/STOP.
        out.mkdir(parents=True, exist_ok=True)
        (out/'STOP').touch()
    _, result = session_files(session)
    deadline = time.monotonic()+900
    while active_session(name):
        if time.monotonic() > deadline:
            raise SystemExit(f'{name}: shutdown not confirmed after 15 minutes; see {out}')
        time.sleep(3)
    state = json.loads(result.read_text()) if result.exists() else {}
    say(f'{name}: stopped ({state.get("status")}; safe to release: {state.get("safe_to_release", state.get("status") == "pass")})')


def status(names):
    for name in names:
        path = STATE/name/'build.json'
        built = json.loads(path.read_text()) if path.exists() else None
        session = active_session(name)
        running = 'not running'
        if session and session.get('run') == 'vm':
            up = vm().ready(session)
            running = ('running ' if up else 'starting ')+session['source'][:12]+f' on {session["host"]}'
            if up:
                running += '\n'+vm().where(name, session)
        elif session and session.get('run') == 'vaio-xp':
            ready = session.get('ready_seconds')
            running = (f'running {session["source"][:12]} since {session["started_utc"]}' if ready is not None else
                       f'starting {session["source"][:12]} since {session["started_utc"]}')
            if ready is not None:
                running += f'\nssh: {shlex.join(vaio_ssh(session))}'
        elif session and session.get('run') == 'vaio-dross':
            running = f'running {session["source"][:12]} since {session["started_utc"]}'
            running += f'\nssh: {shlex.join(dross_ssh(name))}'
        elif session and session.get('run') == 'vaio-q800-probe':
            running = (f'diagnostic S4 probe {session["source"][:12]} since {session["started_utc"]} '
                       '(fail-closed; no interactive readiness, stop can only reconcile netboot)')
        elif session and session.get('run') == 'vaio-guardian-qualify':
            running = f'qualifying {session["source"][:12]} since {session["started_utc"]}'
        elif session and session.get('run') == 'vaio-writer-trial':
            running = f'qualifying writer refusal {session["source"][:12]} since {session["started_utc"]}'
        elif session and session.get('run') == 'vaio-writer-authorized':
            running = f'authorized writer custody {session["source"][:12]} since {session["started_utc"]}'
        elif session:
            ready, _ = session_files(session)
            running = ('running ' if ready.exists() else 'starting ')+session['source'][:12]
        say(f'{name}: {"built "+built["source"][:12]+" at "+built["directory"] if built else "not built"}; {running}')


def main(argv):
    parser = argparse.ArgumentParser(prog='cargo xtask', description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(dest='command', required=True)
    p = commands.add_parser('build'); p.add_argument('target'); p.add_argument('--source', default='HEAD')
    p = commands.add_parser('install'); p.add_argument('target')
    p.add_argument('--dry-run', action='store_true', help='indite, deck, vaio: check all that needs no machine; change nothing')
    p = commands.add_parser('run'); p.add_argument('target'); p.add_argument('--seconds', type=int, default=None)
    p.add_argument('--dry-run', action='store_true', help='indite, deck: check all that needs no machine; start nothing')
    commands.add_parser('stop').add_argument('target')
    commands.add_parser('status').add_argument('target', nargs='?')
    for hidden in ('_checkout', '_build'):
        p = commands.add_parser(hidden); p.add_argument('target'); p.add_argument('sha')
    p = commands.add_parser('_install'); p.add_argument('target'); p.add_argument('out')
    args = parser.parse_args(argv)
    if args.command == 'build': build(args.target, args.source)
    elif args.command in ('install', 'run') and args.dry_run:
        seconds = args.seconds if getattr(args, 'seconds', None) is not None else target_config(args.target).get('seconds', 43200)
        dry_run(args.target, args.command, seconds)
    elif args.command == 'install': install(args.target)
    elif args.command == 'run':
        seconds = args.seconds if args.seconds is not None else target_config(args.target).get('seconds', 43200)
        run_target(args.target, seconds)
    elif args.command == 'stop': stop(args.target)
    elif args.command == 'status': status([args.target] if args.target else list(TARGETS))
    elif args.command == '_checkout': checkout(args.target, args.sha)
    elif args.command == '_build': build_here(args.target, args.sha)
    elif args.command == '_install': install_worker(args.target, args.out)
    return 0


if __name__ == '__main__':
    try:
        sys.exit(main(sys.argv[1:]))
    except subprocess.CalledProcessError as error:
        sys.exit(f'failed: {shlex.join(map(str, error.cmd))}')
