#!/usr/bin/env python3
"""Responsiveness runs on Dross for the VAIO (README.md): scripted input through the test injector, the kernel's trace
from the driver to the display, and a report per run, compared with another when asked.

  perf.py run [--target vaio-vm|vaio] [--scenarios typing,output,...] [--apps terminal,notepad|all] [--label L]
      Runs the scenarios on the target's running session (cargo xtask run TARGET), or on --ssh's, and writes
      ~/dev/dross/results/vaio-perf-<sha>-<what>/: run.json, trace.bin, summary.json and summary.md.
  perf.py ab BASE [HEAD] [--scenarios ...] [--apps ...]
      An A/B on vaio-vm: builds each commit (both must have port/vaio-perf's trace and injector), boots it, runs the
      scenarios, stops it, and compares head with base: compare.md and compare.json beside the two runs.
  perf.py report RUN [--compare BASE_RUN]     the summary again (and a comparison) from a run's files
"""
import argparse
import fcntl
import json
import os
import shlex
import subprocess
import sys
import time
from datetime import datetime, timezone
from pathlib import Path

HERE = Path(__file__).resolve().parent
DROSS = HERE.parents[1]
sys.path.insert(0, str(HERE))
import marks  # noqa: E402
import scenarios  # noqa: E402

RESULTS = Path.home()/'dev/dross/results'
STATE = Path.home()/'.local/state/dross'
# Apps the quick A/B starts; `--apps all` is the catalog's whole list, as the launcher gives it.
QUICK_APPS = ['terminal', 'notepad', 'settings']


def stamp():
    return datetime.now(timezone.utc).strftime('%Y%m%dT%H%M%SZ')


def say(text):
    print(text, flush=True)


# ---- the session -------------------------------------------------------------------------------------------------

def session_ssh(target, state):
    """ssh's argv to root on the target's running session, from the platform state `cargo xtask run` keeps."""
    path = state/target/'session.json'
    if not path.exists():
        raise SystemExit(f'{target}: no session in {state}; start one with cargo xtask run {target}')
    session = json.loads(path.read_text())
    common = ['-o', 'BatchMode=yes', '-o', 'ConnectTimeout=20', '-o', 'StrictHostKeyChecking=no',
              '-o', 'UserKnownHostsFile=/dev/null', '-o', 'LogLevel=ERROR',
              '-o', 'ControlMaster=auto', '-o', f'ControlPath=/tmp/vaio-perf-{os.getpid()}-%C', '-o', 'ControlPersist=60']
    if session.get('run') == 'vm':
        vm = json.loads(subprocess.check_output(['ssh', session['host'], f'cat {shlex.quote(session["remote"])}/vm.json']))
        if not vm.get('ssh_port') or not session.get('ssh_key'):
            raise SystemExit(f'{target}: the session has no SSH (a build from before vaio-vm had it?)')
        return ['ssh', '-i', session['ssh_key'], '-p', str(vm['ssh_port']), '-J', session['host'], *common,
                'root@127.0.0.1'], session
    if session.get('run') == 'vaio-dross':
        # Resident installs keep the keys of confirmed and trial images in STATE/TARGET/keys.
        keys = sorted((state/target/'keys').glob('*.key'), key=lambda p: p.stat().st_mtime, reverse=True)
        if not keys:
            raise SystemExit(f'{target}: no kept install keys; use --ssh and --source for an existing resident image')
        return ['ssh', *[word for key in keys for word in ('-i', str(key))], '-o', 'IdentitiesOnly=yes',
                *common, f'root@{session["address"]}'], session
    if session.get('run') == 'vaio-xp':
        return ['ssh', '-i', session['ssh_key'], *common, f'root@{session["address"]}'], session
    raise SystemExit(f'{target}: run method {session.get("run")} is not one this knows')


class Shell:
    def __init__(self, argv):
        self.argv = argv

    def run(self, command, data=None, timeout=120, check=True):
        result = subprocess.run([*self.argv, command], input=data, capture_output=True, timeout=timeout)
        if check and result.returncode:
            raise RuntimeError(f'{command!r} failed ({result.returncode}): {result.stderr.decode(errors="replace").strip()}')
        return result.stdout

    def text(self, command, **kw):
        return self.run(command, **kw).decode(errors='replace')

    def sample(self):
        return marks.parse_proc(self.text('cat /proc/stat /proc/meminfo /proc/[0-9]*/stat 2>/dev/null', check=False))

    def mark(self, id, arg2, then=''):
        """A scenario mark on the kernel's clock, then a command in the same breath."""
        return self.text(f'echo 20 {id} 0 {arg2} > /dev/trace' + (f' && {then}' if then else ''), check=False)


class Reader:
    """The trace, read from where the last read stopped; everything read is kept."""

    def __init__(self, shell):
        self.shell = shell
        self.data = bytearray()
        self.next = 0
        self.lost = 0

    def read(self):
        chunk = self.shell.run(f'cat /dev/trace/{self.next}', timeout=120)
        got = marks.decode(chunk)
        if got:
            self.lost += marks.gaps(got, self.next if self.next else None)
            self.next = got[-1].number + 1
            self.data += chunk
        return got


# ---- a run ---------------------------------------------------------------------------------------------------------

def wait_for_end(reader, number, seconds):
    """Reads the trace until the scenario's END step has played (the injector marks it), for at most `seconds`."""
    deadline = time.monotonic() + seconds
    while True:
        got = reader.read()
        if any(m.stage == marks.NUMBER['SCENARIO'] and m.id == number and m.arg2 == scenarios.END_PHASE for m in got):
            return True
        if time.monotonic() > deadline:
            return False
        time.sleep(1)


def play(shell, reader, number, name, slow):
    build, options = scenarios.SCENARIOS[name]
    script = build(number, slow)
    record = {'number': number, 'name': name, 'steps': len(script.steps), 'script_seconds': round(script.seconds(), 3),
              **{k: v for k, v in options.items() if k != 'setup'}}
    for path, file in options.get('setup', {}).items():
        shell.run(f'cat > {path}', data=(HERE/file).read_bytes())
    samples = {'before': shell.sample()}
    reader.read()
    shell.run('cat > /dev/seat-inject', data=script.bytes())
    time.sleep(script.seconds() / 2)
    if not options.get('quiet'):
        samples['during'] = shell.sample()
    time.sleep(max(0.0, script.seconds() / 2))
    record['ended'] = wait_for_end(reader, number, 60 * slow)
    samples['after'] = shell.sample()
    record['samples'] = samples
    say(f'  {name}: {record["steps"]} steps over {record["script_seconds"]} s'
        + ('' if record['ended'] else '; its end mark never came'))
    return record


def launches(shell, reader, number, apps, slow):
    """Each app opened (`open APP`) and closed: cold (its first start since boot) then warm."""
    record = {'number': number, 'name': 'apps', 'launches': []}
    samples = {'before': shell.sample()}
    shell.mark(number, scenarios.START_PHASE)
    mark = 100
    for which in ('cold', 'warm'):
        for app in apps:
            if which == 'cold' and app == 'terminal':
                continue  # started at boot: its cold start is the boot's
            mark += 1
            shell.text(f'close {shlex.quote(app)}', check=False)
            time.sleep(2 * slow)
            reader.read()
            before = reader.next
            shell.mark(mark, 3, f'open {shlex.quote(app)}')
            limit = 60 * slow
            started = time.monotonic()
            seen = None
            # Polls the trace every 2 s until the app's window has presented and gone quiet for 2 s.
            while time.monotonic() - started < limit:
                time.sleep(2)
                reader.read()
                trace = marks.Trace(marks.decode(bytes(reader.data)))
                result = marks.launch_result(trace, {'mark': mark, 'app': app, 'pass': which, 'limit_s': limit}, before)
                if 'first_frame_ms' in result:
                    if seen == result.get('presents'):
                        break
                    seen = result.get('presents')
            if which == 'warm' and len(samples) == 1:
                samples['during'] = shell.sample()
            record['launches'].append({'app': app, 'pass': which, 'mark': mark, 'limit_s': limit, 'from_record': before})
            say(f'  {app} ({which}): {"window up" if seen is not None else "no window in " + str(round(limit)) + " s"}')
            shell.text(f'close {shlex.quote(app)}', check=False)
            time.sleep(2 * slow)
    shell.text('open terminal', check=False)
    time.sleep(2 * slow)
    shell.mark(number, scenarios.END_PHASE)
    reader.read()
    samples['after'] = shell.sample()
    record['samples'] = samples
    return record


def catalog_apps():
    """The apps the launcher lists on the VAIO (desktop/tools/app_catalog.py, catalog `vaio`)."""
    sys.path.insert(0, str(DROSS/'desktop/tools'))
    import app_catalog
    return [entry.id for entry in app_catalog.platform('vaio').entries if entry.listed]


def run(args):
    state = Path(args.state) if args.state else Path(os.environ.get('DROSS_PLATFORM_STATE') or STATE/'platforms')
    if args.ssh:
        argv, session = shlex.split(args.ssh), {'source': args.source}
    else:
        argv, session = session_ssh(args.target, state)
    source = session.get('source') or args.source or 'unknown'
    shell = Shell(argv)
    shell.run('true', timeout=60)
    probe = subprocess.run([*argv, ': > /dev/seat-inject'], capture_output=True)
    if probe.returncode:
        raise SystemExit('no injector: /dev/seat-inject does not open (a build without port/vaio-perf\'s '
                         f'oscar-seat-inject?): {probe.stderr.decode(errors="replace").strip()}')
    names = args.scenarios.split(',') if args.scenarios else scenarios.DEFAULT
    unknown = [n for n in names if n not in scenarios.SCENARIOS and n != 'apps']
    if unknown:
        raise SystemExit(f'unknown scenarios: {", ".join(unknown)}; there are {", ".join([*scenarios.SCENARIOS, "apps"])}')
    what = f'{args.target}-{args.label or "run"}-{stamp()}'
    out = Path(args.out) if args.out else RESULTS/f'vaio-perf-{source[:12]}-{what}'
    out.mkdir(parents=True, exist_ok=False)
    say(f'vaio perf: {source[:12]} on {args.target}: {", ".join(names)} -> {out}')
    reader = Reader(shell)
    reader.read()
    records = []
    # What an earlier run in this session left in the ring stays readable, for the windows it opened, but its marks
    # aren't this run's.
    meta = {'source': source, 'target': args.target, 'label': args.label, 'started_utc': stamp(), 'ssh': argv,
            'slow': args.slow, 'first_record': reader.next, 'scenarios': records}
    try:
        for number, name in enumerate(names, 1):
            if name == 'apps':
                apps = catalog_apps() if args.apps == 'all' else (args.apps.split(',') if args.apps else QUICK_APPS)
                records.append(launches(shell, reader, number, apps, args.slow))
            else:
                records.append(play(shell, reader, number, name, args.slow))
    finally:
        reader.read()
        meta['records_lost'] = reader.lost
        meta['ended_utc'] = stamp()
        meta['scenarios'] = [r for r in records if not scenarios.SCENARIOS.get(r['name'], (None, {}))[1].get('skip')]
        (out/'trace.bin').write_bytes(bytes(reader.data))
        (out/'run.json').write_text(json.dumps(meta, indent=2) + '\n')
    summary = report(out, args.compare)
    say((out/'summary.md').read_text())
    return out, summary


def observe(args):
    """Passive, bounded measurements of a session being used by someone else."""
    state = Path(args.state) if args.state else Path(os.environ.get('DROSS_PLATFORM_STATE') or STATE/'platforms')
    argv = shlex.split(args.ssh) if args.ssh else session_ssh(args.target, state)[0]
    shell = Shell(argv)
    previous = None
    for n in range(args.samples):
        if n:
            time.sleep(args.interval)
        sample = marks.parse_proc(shell.text('cat /proc/meminfo /proc/stat; cat /proc/[0-9]*/stat 2>/dev/null || :',
                                             timeout=30))
        if not sample['memory_kb'] or not sample['cpu']:
            raise SystemExit('missing system counters in /proc')
        say(json.dumps({'utc': stamp(), **sample, 'cpu_delta': marks.cpu_by_process(previous, sample)}))
        previous = sample


def report(out, base=None):
    out = Path(out)
    summary = marks.analyze(out)
    (out/'summary.json').write_text(json.dumps(summary, indent=2) + '\n')
    (out/'summary.md').write_text(marks.markdown(summary))
    if base:
        base_summary = json.loads((Path(base)/'summary.json').read_text())
        result = marks.compare(base_summary, summary)
        (out/'compare.json').write_text(json.dumps(result, indent=2) + '\n')
        (out/'compare.md').write_text(marks.compare_markdown(result))
    return summary


# ---- A/B -----------------------------------------------------------------------------------------------------------

def platform(state, *command, check=True):
    env = dict(os.environ, DROSS_PLATFORM_STATE=str(state))
    return subprocess.run([sys.executable, str(DROSS/'tools/platform.py'), *command], cwd=DROSS, env=env, check=check)


def side(rev, label, args):
    """Builds `rev` for vaio-vm (unless its last build is that commit), boots it, runs the scenarios and stops it."""
    sha = subprocess.check_output(['git', 'rev-parse', '--verify', rev + '^{commit}'], cwd=DROSS, text=True).strip()
    state = STATE/'vaio-perf-ab'/sha[:12]
    built = state/'vaio-vm'/'build.json'
    # The standard run command checks and restores a pruned build of this revision.
    if not built.exists() or json.loads(built.read_text()).get('source') != sha:
        say(f'{label}: building {sha[:12]} for vaio-vm')
        platform(state, 'build', 'vaio-vm', '--source', sha)
    say(f'{label}: booting {sha[:12]}')
    platform(state, 'stop', 'vaio-vm', check=False)
    platform(state, 'run', 'vaio-vm', '--seconds', '7200')
    try:
        ns = argparse.Namespace(target='vaio-vm', state=str(state), ssh=None, source=sha, scenarios=args.scenarios,
                                apps=args.apps, label=f'{args.label}-{label}' if args.label else label, out=None,
                                slow=args.slow, compare=None)
        out, _ = run(ns)
    finally:
        platform(state, 'stop', 'vaio-vm', check=False)
    return out


def ab(args):
    # One A/B at a time from this machine: two VMs at once on voyage would measure each other.
    lock = (STATE/'vaio-perf-ab.lock')
    lock.parent.mkdir(parents=True, exist_ok=True)
    held = lock.open('a')
    try:
        fcntl.flock(held, fcntl.LOCK_EX | fcntl.LOCK_NB)
    except BlockingIOError:
        say('another A/B is running from this machine; waiting for it')
        fcntl.flock(held, fcntl.LOCK_EX)
    base = side(args.base, 'base', args)
    head = side(args.head, 'head', args)
    report(head, base)
    say((head/'compare.md').read_text())
    say(f'base: {base}\nhead: {head}\ncomparison: {head}/compare.md')


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(dest='command', required=True)
    for name in ('run', 'ab'):
        p = commands.add_parser(name)
        if name == 'run':
            p.add_argument('--target', default='vaio-vm', choices=['vaio-vm', 'vaio'])
            p.add_argument('--state', help='the platform state `cargo xtask run` used (DROSS_PLATFORM_STATE)')
            p.add_argument('--ssh', help='ssh to root on Dross, instead of the target\'s session')
            p.add_argument('--source', help='with --ssh: the commit the session runs')
            p.add_argument('--out', help='the run\'s directory (default under ~/dev/dross/results)')
            p.add_argument('--compare', help='a previous run\'s directory to compare with')
        else:
            p.add_argument('base')
            p.add_argument('head', nargs='?', default='HEAD')
        p.add_argument('--scenarios', help=f'comma-separated, from {", ".join(scenarios.DEFAULT)} (default: all)')
        p.add_argument('--apps', help=f'the apps to start: comma-separated, or all (default {",".join(QUICK_APPS)})')
        p.add_argument('--label', help='a word for the run\'s directory name')
        p.add_argument('--slow', type=float, default=1.0, help='waits multiplied by this (the VAIO: 3)')
    p = commands.add_parser('report')
    p.add_argument('run')
    p.add_argument('--compare')
    p = commands.add_parser('observe', help='read only: JSON samples, without injecting input or opening apps')
    p.add_argument('--target', default='vaio', choices=['vaio-vm', 'vaio'])
    p.add_argument('--state')
    p.add_argument('--ssh')
    p.add_argument('--samples', type=int, choices=range(1, 61), metavar='1..60', default=3)
    p.add_argument('--interval', type=int, choices=range(5, 61), metavar='5..60', default=5)
    args = parser.parse_args()
    if args.command == 'run':
        run(args)
    elif args.command == 'ab':
        ab(args)
    elif args.command == 'observe':
        observe(args)
    else:
        report(args.run, args.compare)
        say((Path(args.run)/'summary.md').read_text())
        if args.compare:
            say((Path(args.run)/'compare.md').read_text())


if __name__ == '__main__':
    main()
