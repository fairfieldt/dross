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
import json
import os
from pathlib import Path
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


def target_config(name):
    if name not in TARGETS:
        raise SystemExit(f'unknown target {name}; targets: {", ".join(TARGETS)}')
    return TARGETS[name]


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
                 'indite-installed': ('run/READY.json', 'run/result.json'), 'deck-sd': ('READY.json', 'result.json')}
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
    path = STATE/name/'installed.json'
    return json.loads(path.read_text()) if path.exists() else None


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
    return STATE/name/'sessions'


def session_files(session):
    out = Path(session['out'])
    ready, result = SESSION_FILES[session.get('run', 'five-desktop')]
    return out/ready, out/result


def active_session(name):
    path = STATE/name/'session.json'
    if not path.exists():
        return None
    session = json.loads(path.read_text())
    if session.get('run') == 'vm':
        return session if vm().alive(session) else None
    if session.get('run') == 'vaio-xp':
        # Nothing reports from the VAIO: the session is what `run` started and `stop` hasn't ended.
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


def run_vm(name, t, built, seconds):
    out = session_dir(name)/stamp()
    out.mkdir(parents=True)
    session = vm().start(name, t, built, seconds, out, CONFIG, DROSS, say)
    save(STATE/name/'session.json', session)
    say(f'{name}: booting on {session["host"]}; waiting for the launcher and its apps')
    ready = vm().wait_ready(name, session, out, say)
    session['ssh_key'] = vm().fetch_key(session, out)
    save(STATE/name/'session.json', session)
    say(f'{name}: ready in {ready["boot_seconds"]} s, running {built["source"][:12]}; the launcher listed the catalog\'s '
        f'apps and started the terminal. It stays up for {seconds} s or until: cargo xtask stop {name}')
    say(vm().where(name, session))


def run_target(name, seconds):
    t = target_config(name)
    built = last_build(name)
    if active_session(name):
        raise SystemExit(f'{name} is already running; cargo xtask status {name}, or cargo xtask stop {name}')
    if t['run'] == 'vm':
        return run_vm(name, t, built, seconds)
    if t['run'] == 'vaio-xp':
        return run_vaio(name, built, seconds)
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
    if session.get('run') == 'vm':
        state = vm().stop(name, session, say)
        say(f'{name}: stopped ({state.get("status")}; clean end through powerd: {state.get("clean_end")}; '
            f'{state.get("end_request") or state.get("stop_reason")})')
        return
    method = session.get('run', 'five-desktop')
    if method == 'five-desktop':
        run([sys.executable, DROSS/'stability/five_desktop.py', 'stop', '--out', out], cwd=DROSS/'stability')
    elif method == 'hallow-ram':
        run([sys.executable, HALLOW/'platform_session.py', 'stop', '--out', out], cwd=HALLOW)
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
    p = commands.add_parser('run'); p.add_argument('target'); p.add_argument('--seconds', type=int, default=43200)
    p.add_argument('--dry-run', action='store_true', help='indite, deck: check all that needs no machine; start nothing')
    commands.add_parser('stop').add_argument('target')
    commands.add_parser('status').add_argument('target', nargs='?')
    for hidden in ('_checkout', '_build'):
        p = commands.add_parser(hidden); p.add_argument('target'); p.add_argument('sha')
    p = commands.add_parser('_install'); p.add_argument('target'); p.add_argument('out')
    args = parser.parse_args(argv)
    if args.command == 'build': build(args.target, args.source)
    elif args.command in ('install', 'run') and args.dry_run: dry_run(args.target, args.command, getattr(args, 'seconds', 43200))
    elif args.command == 'install': install(args.target)
    elif args.command == 'run': run_target(args.target, args.seconds)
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
