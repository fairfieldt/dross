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
    run(['git', 'push', '-q', '--force', mirror, f'{sha}:refs/builds/{sha}'], cwd=REPO)
    # The builder runs this file from the commit being built, so a build is that commit's own procedure.
    bootstrap = (f'cd {shlex.quote(root)} && mkdir -p trees && '
                 f'if [ ! -e trees/{name}/.git ]; then git --git-dir=dross.git worktree add -q --detach trees/{name} {sha}; fi && '
                 f'python3 trees/{name}/dross/tools/platform.py _checkout {name} {sha} && '
                 f'python3 trees/{name}/dross/tools/platform.py _build {name} {sha}')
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


def cached(kind, key, make):
    """A directory under cache/KIND/KEY, made once by make(directory)."""
    root = Path(BUILDER['root'])/'cache'/kind
    done = root/key
    if done.is_dir():
        return done
    work = root/f'{key}.{os.getpid()}.partial'
    shutil.rmtree(work, ignore_errors=True)
    work.mkdir(parents=True)
    make(work)
    work.replace(done)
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
    print(f'BUILD {out}', flush=True)


# ---- install and run ---------------------------------------------------------------------------------------

def last_build(name):
    path = STATE/name/'build.json'
    if not path.exists():
        raise SystemExit(f'{name}: nothing built yet; run: cargo xtask build {name}')
    return json.loads(path.read_text())


# How each run method's session reports: its directory's READY and result files, relative to the session directory.
SESSION_FILES = {'five-desktop': ('run/READY.json', 'run/result.json'), 'hallow-ram': ('READY.json', 'result.json')}
HALLOW = DROSS/'aarch64/apple'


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


def install(name):
    t = target_config(name)
    built = last_build(name)
    if t['install'] == 'none':
        say(f'{name}: boots its image into RAM each time; nothing to install. Start it with: cargo xtask run {name}')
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
    raise SystemExit(f'{name}: install method {t["install"]!r} is not implemented')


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
    out = Path(session['out'])
    _, result = session_files(session)
    if result.exists() and json.loads(result.read_text()).get('phase') == 'finished':
        return None
    launch = out/'launch.json'
    if launch.exists():
        pid = json.loads(launch.read_text())['pid']
        alive = subprocess.run(['ps', '-o', 'stat=', '-p', str(pid)], capture_output=True, text=True).stdout.strip()
        if not alive or alive.startswith('Z'):
            return None
    return session


def run_target(name, seconds):
    t = target_config(name)
    built = last_build(name)
    if active_session(name):
        raise SystemExit(f'{name} is already running; cargo xtask status {name}, or cargo xtask stop {name}')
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
    else:
        python = hallow_tools()/'venv/bin/python'   # the m1n1 proxy client's, with pyserial
        hallow_tools(chainloading=True)
        run([python, HALLOW/'platform_session.py', 'start', '--build', directory, '--source', built['source'],
             '--seconds', seconds, '--out', out], cwd=HALLOW)
    session = {'out': str(out), 'source': built['source'], 'started_utc': stamp(), 'seconds': seconds, 'run': t['run']}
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
            raise SystemExit(f'{name}: the run ended before the desktop was ready; see {out}/supervisor.log')
        if time.monotonic()-last > 60:
            phase = json.loads(result.read_text()).get('phase') if result.exists() else 'waiting for the lease'
            say(f'{name}: {phase}')
            last = time.monotonic()
        time.sleep(3)
    say(f'{name}: ready, running {built["source"][:12]}. It stays up for {seconds} s or until: cargo xtask stop {name}')


def stop(name):
    target_config(name)
    session = active_session(name)
    if not session:
        say(f'{name}: not running')
        return
    out = Path(session['out'])
    if session.get('run', 'five-desktop') == 'five-desktop':
        run([sys.executable, DROSS/'stability/five_desktop.py', 'stop', '--out', out], cwd=DROSS/'stability')
    else:
        run([sys.executable, HALLOW/'platform_session.py', 'stop', '--out', out], cwd=HALLOW)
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
        if session:
            ready, _ = session_files(session)
            running = ('running ' if ready.exists() else 'starting ')+session['source'][:12]
        say(f'{name}: {"built "+built["source"][:12]+" at "+built["directory"] if built else "not built"}; {running}')


def main(argv):
    parser = argparse.ArgumentParser(prog='cargo xtask', description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(dest='command', required=True)
    p = commands.add_parser('build'); p.add_argument('target'); p.add_argument('--source', default='HEAD')
    commands.add_parser('install').add_argument('target')
    p = commands.add_parser('run'); p.add_argument('target'); p.add_argument('--seconds', type=int, default=43200)
    commands.add_parser('stop').add_argument('target')
    commands.add_parser('status').add_argument('target', nargs='?')
    for hidden in ('_checkout', '_build'):
        p = commands.add_parser(hidden); p.add_argument('target'); p.add_argument('sha')
    args = parser.parse_args(argv)
    if args.command == 'build': build(args.target, args.source)
    elif args.command == 'install': install(args.target)
    elif args.command == 'run': run_target(args.target, args.seconds)
    elif args.command == 'stop': stop(args.target)
    elif args.command == 'status': status([args.target] if args.target else list(TARGETS))
    elif args.command == '_checkout': checkout(args.target, args.sha)
    elif args.command == '_build': build_here(args.target, args.sha)
    return 0


if __name__ == '__main__':
    try:
        sys.exit(main(sys.argv[1:]))
    except subprocess.CalledProcessError as error:
        sys.exit(f'failed: {shlex.join(map(str, error.cmd))}')
