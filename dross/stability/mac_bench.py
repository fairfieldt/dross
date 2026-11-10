#!/usr/bin/env python3
"""The Mac Pro benchmark (RUN-MANIFEST.md, "Mac Pro benchmark"): boots an image built with
`cargo xtask image indite ... -- ... --check --bench` several times through run_prepared.py, one lease per boot,
and reduces each boot's log to its numbers.

  mac_bench.py run IMAGE_DIR --boots N --out OUT    IMAGE_DIR is xtask's --out, local or HOST:/path
  mac_bench.py summary OUT                          OUT/summary.json again, from the boots' logs

OUT gets manifest.json, boot-1 ... boot-N (run_prepared.py's results) and summary.json. A rerun of `run` with the
same OUT boots only what isn't there yet.
"""
import argparse
import json
from pathlib import Path
import re
import statistics
import subprocess
import sys
import run_manifest

HERE = Path(__file__).resolve().parent
# What a boot must log, besides the verdict: the last workload's line, and that Quake ended.
REQUIRED = ['all checks passed', 'BENCH cpu-mhz pass=2', 'BENCH quake-exit']
# run_prepared waits this long for the bench, and 360 s more for Linux to come back.
SECONDS = 240
RECORD = re.compile(r'^\d+,(\d+),(\d+),[^;]*;(.*)$')
FIELDS = re.compile(r'(\w+)=(\S+)')
TIMEDEMO = re.compile(r'(\d+) frames\s+([\d.]+) seconds\s+([\d.]+) fps')
# drminfo's samples, logged as busybox's: a `device` line starts each D700's, gpu0's (02:00.0) and then gpu1's (06:00.0).
DEVICE = re.compile(r'busybox: device /proc/self/fd/\d+$')
SAMPLE = re.compile(r'busybox: ([\d.]+) (\d+) (\d+) (\d+) ')


def records(directory):
    """The kernel log records (seq, us, message) the runner captured over native SSH, each once, in order."""
    seen = {}
    for path in sorted(Path(directory).glob('native-*.log')):
        for line in path.read_text(errors='replace').splitlines():
            m = RECORD.match(line)
            if m:
                seen[int(m[1])] = (int(m[2]), m[3])
    return [(seq, us, message) for seq, (us, message) in sorted(seen.items())]


def spread(values):
    values = sorted(values)
    if not values:
        return None
    return {'median': statistics.median(values), 'min': values[0], 'max': values[-1], 'n': len(values)}


def number(text):
    return float(text) if '.' in text else int(text)


def boot(directory):
    """One boot's numbers. A workload with no line is absent, not zero."""
    log = records(directory)
    lines = {}
    for _, us, message in log:
        at = message.find('BENCH ')
        if at >= 0:
            kind, _, rest = message[at + 6:].partition(' ')
            lines.setdefault(kind, []).append((us, dict(FIELDS.findall(rest))))
    out = {}
    cpu = {}
    for _, f in lines.get('cpu-mhz', []):
        cpu.setdefault('pass' + f['pass'], {})[f['load']] = {k: int(f[k]) for k in ('min', 'median', 'max')}
    if cpu:
        out['cpu_mhz'] = cpu
    for kind, key in [('null-syscall', 'null_syscall_ns'), ('round-trip', 'round_trip_ns')]:
        medians = [number(f['median_ns']) for _, f in lines.get(kind, []) if f.get('pass') == '1']
        if medians:
            out[key] = {**spread(medians), 'each': medians}
    if any(f.get('ok') == '0' for _, f in lines.get('round-trip', [])):
        out['round_trip_errors'] = True
    fork = [int(f['centiseconds']) * 10000 / int(f['n']) for _, f in lines.get('fork-exec', [])]
    if fork:
        out['fork_exec_us'] = {**spread(fork), 'each': fork, 'starts': int(lines['fork-exec'][0][1]['n'])}
    pipe = [int(f['mib']) * 100 / max(int(f['centiseconds']), 1) for _, f in lines.get('pipe', [])]
    if pipe:
        out['pipe_mib_s'] = {**spread(pipe), 'each': pipe}
    parallel = {}
    for _, f in lines.get('parallel', []):
        parallel.setdefault(int(f['procs']), []).append(int(f['centiseconds']) / 100)
    if parallel:
        out['parallel_s'] = {str(procs): {**spread(each), 'each': each} for procs, each in sorted(parallel.items())}
    for _, f in lines.get('quake-exit', []):
        out['quake_exited_itself'] = f.get('self') == '1'
    samples, gpu = {}, -1
    for _, us, message in log:
        if DEVICE.search(message):
            gpu += 1
        elif (s := SAMPLE.search(message)) and gpu >= 0:
            samples.setdefault(f'gpu{gpu}', []).append((us, int(s[2]), int(s[3]), int(s[4])))
    def clocks(rows):
        return {'samples': len(rows), 'sclk_mhz': spread([r[1] for r in rows]), 'mclk_mhz': spread([r[2] for r in rows]),
                'temp_c': spread([r[3] / 1000 for r in rows])}
    if 'gpu0' in samples:
        out['gpu0_clocks_idle'] = clocks(samples['gpu0'])
    demos = [(us, m) for _, us, message in log for m in [TIMEDEMO.search(message)] if m and 'quake' in message]
    for (end, m), key in zip(demos, ['quake']):
        out[key] = {'frames': int(m[1]), 'seconds': float(m[2]), 'fps': float(m[3])}
        # gpu1's clocks while the timedemo ran: samples logged between its start and its result.
        start = end - float(m[2]) * 1e6
        rows = [r for r in samples.get('gpu1', []) if start <= r[0] <= end]
        if rows:
            out[key]['gpu1_clocks'] = clocks(rows)
    return out


def summary(out):
    out = Path(out)
    boots = {}
    for directory in sorted(out.glob('boot-*'), key=lambda p: int(p.name.split('-')[1])):
        result = directory / 'result.json'
        status = json.loads(result.read_text()).get('status') if result.exists() else None
        boots[directory.name] = {'status': status, **boot(directory)}
    passed = [b for b in boots.values() if b['status'] == 'pass']
    across = {}
    for key, value in [('null_syscall_ns', lambda b: b['null_syscall_ns']['median']),
                       ('round_trip_ns', lambda b: b['round_trip_ns']['median']),
                       ('fork_exec_us', lambda b: b['fork_exec_us']['median']),
                       ('pipe_mib_s', lambda b: b['pipe_mib_s']['median']),
                       ('parallel1_s', lambda b: b['parallel_s']['1']['median']),
                       ('parallel24_s', lambda b: b['parallel_s']['24']['median']),
                       ('parallel36_s', lambda b: b['parallel_s']['36']['median']),
                       ('quake_fps', lambda b: b['quake']['fps']),
                       ('cpu0_mhz_alone', lambda b: b['cpu_mhz']['pass1']['alone']['median']),
                       ('gpu1_sclk_mhz', lambda b: b['quake']['gpu1_clocks']['sclk_mhz']['median'])]:
        values = []
        for b in passed:
            try:
                values.append(value(b))
            except (KeyError, TypeError):
                pass
        if values:
            across[key] = {**spread(values), 'each': values}
    manifest = json.loads((out / 'manifest.json').read_text()) if (out / 'manifest.json').exists() else {}
    result = {'source': manifest.get('source_commit_claimed'),
              'artifact_sha256': (manifest.get('artifacts') or [{}])[0].get('sha256'),
              'boots_passed': len(passed), 'across_boots': across, 'boots': boots}
    (out / 'summary.json').write_text(json.dumps(result, indent=2) + '\n')
    return result


def image_record(image_dir):
    """xtask's image.json for IMAGE_DIR, here or on another machine."""
    remote = run_manifest.remote(image_dir)
    if remote:
        command = run_manifest.ssh(remote[0]) + ['cat -- ' + remote[1].rstrip('/') + '/image.json']
        return json.loads(subprocess.run(command, capture_output=True, text=True, check=True, timeout=60).stdout)
    return json.loads((Path(image_dir) / 'image.json').read_text())


def prepare(image_dir, out):
    record = image_record(image_dir)
    if record.get('platform') != 'indite' or '--bench' not in record.get('command', []):
        raise ValueError(f'{image_dir} is not a `cargo xtask image indite ... --bench` build')
    manifest = run_manifest.prepare('indite', record['source'], 'indite-boot', SECONDS,
                                    [image_dir.rstrip('/') + '/DROSS.EFI'], {'required': REQUIRED})
    if manifest['artifacts'][0]['sha256'] != record['artifacts']['DROSS.EFI']['sha256']:
        raise ValueError('DROSS.EFI differs from its image.json')
    path = out / 'manifest.json'
    if path.exists():
        if json.loads(path.read_text()) != manifest:
            raise ValueError(f'{path} is for another image; use a new OUT')
    else:
        path.write_text(json.dumps(manifest, indent=2) + '\n')
    return path


def run(image_dir, boots, out):
    out = Path(out).resolve()
    if 'target' in out.parts:
        raise ValueError('OUT must be retained, outside target/')
    out.mkdir(parents=True, exist_ok=True)
    manifest = prepare(image_dir, out)
    for i in range(1, boots + 1):
        directory = out / f'boot-{i}'
        if (directory / 'result.json').exists():
            continue
        if directory.exists():
            raise RuntimeError(f'{directory} has no result: a boot ended early; look at it, then move it aside')
        code = subprocess.run([sys.executable, str(HERE / 'run_prepared.py'), '--manifest', str(manifest),
                               '--out', str(directory)]).returncode
        result = json.loads((directory / 'result.json').read_text()) if (directory / 'result.json').exists() else {}
        summary(out)
        print(f'boot {i}: exit {code}, {result.get("status")}, lease {result.get("lease_action")}', flush=True)
        # A lease kept for a machine that may not be back in Linux: stop, as the next boot would wait on it.
        if result.get('lease_action') not in ('released', 'yielded'):
            raise RuntimeError(f'boot {i} kept its lease; see {directory}')
    return summary(out)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = parser.add_subparsers(dest='command', required=True)
    r = sub.add_parser('run')
    r.add_argument('image_dir')
    r.add_argument('--boots', type=int, default=3)
    r.add_argument('--out', type=Path, required=True)
    s = sub.add_parser('summary')
    s.add_argument('out', type=Path)
    args = parser.parse_args()
    try:
        result = run(args.image_dir, args.boots, args.out) if args.command == 'run' else summary(args.out)
    except (OSError, ValueError, KeyError, RuntimeError, subprocess.SubprocessError) as error:
        print(f'mac_bench: {error}', file=sys.stderr)
        return 1
    print(json.dumps(result['across_boots'], indent=2))
    return 0 if result['boots_passed'] == len(result['boots']) and result['boots'] else 1


if __name__ == '__main__':
    sys.exit(main())
