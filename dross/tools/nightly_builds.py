#!/usr/bin/env python3
"""The nightly build check: `cargo xtask build TARGET` for every target in platforms.toml, from a branch's head.

  install [--branch main] [--remote forgejo] [--at HH:MM]   the launchd job on this Mac (pinkerton) and its checkout
  run [--branch B] [--remote R] [--target T ...]           one check now (what the job runs), one target at a time
  status                                                   each target's last result
  uninstall                                                removes the job (the checkout and the logs stay)

The job runs on pinkerton because it is the controller for every builder: voyage's targets build there over SSH (at
nice 19 and ionice idle, the builder's `wrap`), hallow's here. Each night it moves its own checkout
(~/.local/state/dross/nightly/checkout) to the branch's head and runs this file from that commit, so the check is the
branch's own. Targets build one after another; a build already running in a target's tree on the builder finishes first.

For each target it records pass or fail, the commit, the duration, its log and the builder's build directory in
~/.local/state/dross/nightly/results.jsonl, with the night's logs and summary in runs/STAMP/. When a target that passed
on its last check fails, it tells the user: a line in NOTIFY.md and a macOS notification on pinkerton. It also offers
webb3 the message (message_user through webb3-daemon's MCP server), but webb3 takes messages only from an agent's task
and refuses this job ("couldn't tell which task is calling", 2026-11-23); the summary records its answer, so an agent
reading NOTIFY.md or the summary is what puts a broken build in the user's inbox. Builds use their own
platform state (DROSS_PLATFORM_STATE), so `cargo xtask run TARGET` keeps running your last build, not the night's.
Of the night's own builds, the last two per target keep their images; older ones keep only their logs and records."""
import argparse
from datetime import datetime, timezone
import json
import os
from pathlib import Path
import plistlib
import re
import shlex
import signal
import subprocess
import sys
import time
import tomllib

DROSS = Path(__file__).resolve().parents[1]
REPO = DROSS.parent
HOME = Path(os.environ.get('DROSS_NIGHTLY_HOME') or Path.home()/'.local/state/dross/nightly')
LABEL = 'sh.tdf.dross-nightly-builds'
PLIST = Path.home()/'Library/LaunchAgents'/f'{LABEL}.plist'
TARGET_TIMEOUT = 6*60*60      # a first build in a new tree (Mesa, the browser) takes hours
KEEP_IMAGES = 2
PATH = ':'.join([str(Path.home()/'.cargo/bin'), str(Path.home()/'.local/bin'), '/opt/homebrew/bin', '/usr/local/bin',
                 '/usr/bin', '/bin', '/usr/sbin', '/sbin'])


def stamp():
    return datetime.now(timezone.utc).strftime('%Y%m%dT%H%M%SZ')


def records():
    path = HOME/'results.jsonl'
    if not path.exists():
        return []
    return [json.loads(line) for line in path.read_text().splitlines() if line.strip()]


def last_results(branch=None):
    """Each target's last recorded result (on branch, if given)."""
    last = {}
    for record in records():
        if branch is None or record.get('branch') == branch:
            last[record['target']] = record
    return last


# ---- one night's check -------------------------------------------------------------------------------------

def build_one(name, log, state):
    """cargo xtask build NAME from this checkout; returns (status, seconds, build directory, exit code)."""
    env = dict(os.environ, DROSS_PLATFORM_STATE=str(state), PATH=PATH)
    for key in ('CARGO_TARGET_DIR', 'RUSTUP_TOOLCHAIN'):
        env.pop(key, None)
    started = time.monotonic()
    with log.open('w') as out:
        out.write(f'$ cargo xtask build {name}   (in {DROSS}, {stamp()})\n')
        out.flush()
        child = subprocess.Popen(['nice', '-n', '10', 'cargo', 'xtask', 'build', name], cwd=DROSS, env=env,
                                 stdin=subprocess.DEVNULL, stdout=out, stderr=subprocess.STDOUT, start_new_session=True)
        try:
            code = child.wait(TARGET_TIMEOUT)
        except subprocess.TimeoutExpired:
            os.killpg(child.pid, signal.SIGTERM)    # its own process group: only what this check started
            code = child.wait()
            out.write(f'\nnightly: stopped after {TARGET_TIMEOUT} s\n')
    seconds = round(time.monotonic()-started)
    text = log.read_text(errors='replace')
    built = re.findall(r'^\S+: built [0-9a-f]+ at (\S+)$', text, re.M)
    building = re.findall(r'^  log: (\S+)$', text, re.M)
    status = 'pass' if code == 0 and built else 'fail'
    return status, seconds, (built or [None])[-1], code, (building or [None])[-1]


def prune(name, results):
    """The night's own builds of NAME beyond the last KEEP_IMAGES lose their images; logs and records stay."""
    done = set()
    if (HOME/'pruned.jsonl').exists():
        done = {json.loads(line)['directory'] for line in (HOME/'pruned.jsonl').read_text().splitlines() if line}
    mine = [r for r in results if r['target'] == name and r.get('directory')]
    mine = [r for r in mine[:-KEEP_IMAGES] if r['directory'] not in done]
    pruned = []
    for record in mine:
        host, directory = record['directory'].split(':', 1)
        if '/builds/' not in directory:
            continue
        command = f'test -d {shlex.quote(directory)} && find {shlex.quote(directory)} -type f ! -name "*.log" ! -name "*.json" -delete; true'
        argv = ['bash', '-c', command] if local(host) else ['ssh', '-o', 'BatchMode=yes', host, command]
        if subprocess.run(argv).returncode == 0:
            pruned.append(record['directory'])
    return pruned


def local(host):
    import socket
    return host.split('.')[0].lower() == socket.gethostname().split('.')[0].lower()


def run(branch, targets=None):
    config = tomllib.loads((DROSS/'platforms.toml').read_text())
    names = targets or list(config['targets'])
    sha = subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=REPO, text=True).strip()
    night = HOME/'runs'/stamp()
    night.mkdir(parents=True)
    state = HOME/'platform-state'
    before = last_results(branch)
    print(f'nightly: {branch} at {sha[:12]}: {", ".join(names)} ({night})', flush=True)
    results = []
    for name in names:
        log = night/f'{name}.log'
        print(f'nightly: building {name}', flush=True)
        status, seconds, directory, code, build_log = build_one(name, log, state)
        record = {'target': name, 'branch': branch, 'commit': sha, 'status': status, 'seconds': seconds,
                  'exit': code, 'log': str(log), 'directory': directory, 'build_log': build_log, 'night': night.name,
                  'finished_utc': stamp()}
        results.append(record)
        with (HOME/'results.jsonl').open('a') as out:
            out.write(json.dumps(record)+'\n')
        print(f'nightly: {name}: {status} in {seconds} s ({log})', flush=True)
        # Only after a pass: a failed night's last good image stays.
        if status == 'pass':
            ours = [r for r in records() if r['target'] == name and r['status'] == 'pass']
            for path in prune(name, ours):
                with (HOME/'pruned.jsonl').open('a') as out:
                    out.write(json.dumps({'directory': path, 'pruned_utc': stamp()})+'\n')
    broke = [r for r in results if r['status'] == 'fail' and before.get(r['target'], {}).get('status') == 'pass']
    fixed = [r for r in results if r['status'] == 'pass' and before.get(r['target'], {}).get('status') == 'fail']
    summary = {'branch': branch, 'commit': sha, 'night': night.name, 'results': results,
               'stopped_building': [r['target'] for r in broke], 'building_again': [r['target'] for r in fixed]}
    lines = [f'# Nightly build check: {branch} at {sha[:12]} ({night.name})', '',
             '| Target | Result | Minutes | Log |', '|---|---|---|---|']
    for r in results:
        lines.append(f'| {r["target"]} | {r["status"]} | {r["seconds"]/60:.0f} | {r["log"]} |')
    if broke:
        lines += ['', 'Stopped building (passed on the last check): '+', '.join(r['target'] for r in broke)]
    if fixed:
        lines += ['', 'Building again: '+', '.join(r['target'] for r in fixed)]
    (night/'summary.md').write_text('\n'.join(lines)+'\n')
    if broke:
        summary['notified'] = notify(branch, sha, broke, night)
    (night/'summary.json').write_text(json.dumps(summary, indent=2)+'\n')
    latest = HOME/'latest'
    latest.unlink(missing_ok=True)
    latest.symlink_to(night.relative_to(HOME))
    print((night/'summary.md').read_text(), flush=True)
    return 0 if all(r['status'] == 'pass' for r in results) else 1


def notify(branch, sha, broke, night):
    """Tells the user which targets stopped building: NOTIFY.md, a macOS notification and webb3."""
    names = ', '.join(r['target'] for r in broke)
    text = (f'Nightly build check: {names} stopped building on {branch} at {sha[:12]} (each passed on its last '
            f'check). Logs: ' + '; '.join(f'{r["target"]}: {r["log"]}' for r in broke) + f'. Summary: {night}/summary.md')
    with (HOME/'NOTIFY.md').open('a') as out:
        out.write(f'- {stamp()}: {text}\n')
    delivered = {'file': str(HOME/'NOTIFY.md')}
    shown = subprocess.run(['osascript', '-e', f'display notification {json.dumps(names + " stopped building")} '
                            f'with title "Dross nightly build"'], capture_output=True)
    delivered['macos'] = shown.returncode == 0
    delivered['webb3'] = webb3_message(text)
    return delivered


def webb3_message(text):
    """message_user through webb3-daemon's MCP server, as an agent's tool call would. Returns what webb3 answered."""
    daemon = Path.home()/'.local/bin/webb3-daemon'
    if not daemon.exists():
        return 'no webb3-daemon'
    try:
        child = subprocess.Popen([daemon, 'mcp', 'claude'], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                 stderr=subprocess.DEVNULL, text=True)

        def call(message, reply=True):
            child.stdin.write(json.dumps(message)+'\n')
            child.stdin.flush()
            return json.loads(child.stdout.readline()) if reply else None
        call({'jsonrpc': '2.0', 'id': 1, 'method': 'initialize', 'params': {
            'protocolVersion': '2025-06-18', 'capabilities': {}, 'clientInfo': {'name': 'dross-nightly', 'version': '1'}}})
        call({'jsonrpc': '2.0', 'method': 'notifications/initialized'}, reply=False)
        answer = call({'jsonrpc': '2.0', 'id': 2, 'method': 'tools/call', 'params': {
            'name': 'message_user', 'arguments': {'text': text, 'urgency': 'normal'}}})
        child.stdin.close()
        child.wait(10)
        result = answer.get('result') or {}
        words = ' '.join(c.get('text', '') for c in result.get('content', []))
        if 'error' in answer or result.get('isError'):
            return f'refused: {answer.get("error") or words}'[:300]
        return f'sent: {words}'[:300]
    except (OSError, ValueError, subprocess.TimeoutExpired) as error:
        return f'failed: {error}'


# ---- the launchd job ---------------------------------------------------------------------------------------

def install(branch, remote, at):
    hour, minute = (int(part) for part in at.split(':'))
    checkout = HOME/'checkout'
    HOME.mkdir(parents=True, exist_ok=True)
    if not (checkout/'.git').exists():
        subprocess.run(['git', 'fetch', '-q', remote, branch], cwd=REPO, check=True)
        subprocess.run(['git', 'worktree', 'add', '-q', '--detach', checkout, 'FETCH_HEAD'], cwd=REPO, check=True)
    # Each night: the branch's head, then that commit's own check. A head without this file (a branch from before it
    # existed) leaves a line saying so.
    script = (f'cd {shlex.quote(str(checkout))} && git fetch -q {shlex.quote(remote)} {shlex.quote(branch)} && '
              f'git checkout -q --detach --force FETCH_HEAD && '
              f'if [ ! -f dross/tools/nightly_builds.py ]; then '
              f'echo "$(date -u +%Y%m%dT%H%M%SZ): {branch} at $(git rev-parse --short HEAD) has no '
              f'dross/tools/nightly_builds.py: nothing checked" >> {shlex.quote(str(HOME/"NOTIFY.md"))}; exit 1; fi && '
              f'exec python3 dross/tools/nightly_builds.py run --branch {shlex.quote(branch)}')
    job = {'Label': LABEL, 'ProgramArguments': ['/bin/sh', '-c', script],
           'EnvironmentVariables': {'PATH': PATH, 'HOME': str(Path.home())},
           'StartCalendarInterval': {'Hour': hour, 'Minute': minute},
           # Without a ProcessType launchd throttles a background job's CPU (about 30x on pinkerton).
           'ProcessType': 'Standard',
           'StandardOutPath': str(HOME/'launchd.log'), 'StandardErrorPath': str(HOME/'launchd.log')}
    PLIST.parent.mkdir(parents=True, exist_ok=True)
    PLIST.write_bytes(plistlib.dumps(job))
    domain = f'gui/{os.getuid()}'
    subprocess.run(['launchctl', 'bootout', f'{domain}/{LABEL}'], capture_output=True)
    subprocess.run(['launchctl', 'bootstrap', domain, PLIST], check=True)
    (HOME/'job.json').write_text(json.dumps({'branch': branch, 'remote': remote, 'at': at, 'checkout': str(checkout),
                                             'installed_utc': stamp(), 'plist': str(PLIST)}, indent=2)+'\n')
    print(f'nightly: {LABEL} checks {remote}/{branch} every night at {at} (local time) from {checkout}')
    print(f'  results: {HOME}/results.jsonl, runs/STAMP/summary.md; launchd output: {HOME}/launchd.log')
    print(f'  now: launchctl kickstart {domain}/{LABEL}; stop: python3 tools/nightly_builds.py uninstall')


def uninstall():
    subprocess.run(['launchctl', 'bootout', f'gui/{os.getuid()}/{LABEL}'], capture_output=True)
    PLIST.unlink(missing_ok=True)
    print(f'nightly: {LABEL} removed; {HOME} (its checkout and logs) stays')


def status():
    job = json.loads((HOME/'job.json').read_text()) if (HOME/'job.json').exists() else None
    print(f'job: {job["remote"]}/{job["branch"]} at {job["at"]}' if job else 'job: not installed')
    for name, r in last_results().items():
        print(f'{name}: {r["status"]} on {r["branch"]} at {r["commit"][:12]}, {r["seconds"]/60:.0f} min, '
              f'{r["finished_utc"]}; {r["log"]}')


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(dest='command', required=True)
    p = commands.add_parser('install')
    p.add_argument('--branch', default='main'); p.add_argument('--remote', default='forgejo')
    p.add_argument('--at', default='01:30', help='local time, HH:MM')
    p = commands.add_parser('run')
    p.add_argument('--branch', default='main', help='what the results are recorded under (the checkout is built)')
    p.add_argument('--target', action='append', help='only these targets (default every one in platforms.toml)')
    commands.add_parser('status')
    commands.add_parser('uninstall')
    args = parser.parse_args()
    if args.command == 'install':
        install(args.branch, args.remote, args.at)
    elif args.command == 'run':
        return run(args.branch, args.target)
    elif args.command == 'status':
        status()
    else:
        uninstall()
    return 0


if __name__ == '__main__':
    sys.exit(main())
