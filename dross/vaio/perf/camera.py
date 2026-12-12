#!/usr/bin/env python3
"""The camera check (README.md, "Camera check"): whether the trace's glass times are what the panel shows. For the
user to run; written but never run by the agent that wrote it.

A C922 on this Mac watches the VAIO's panel while `perf.py run --scenarios camera` turns the Terminal bright and dark
40 times with injected keys (flip.sh). The camera's frames give when each flip reached the glass, on this Mac's clock;
the trace gives when the injector wrote each key and when the frame that answered it reached the glass, on the VAIO's
clock. The two clocks differ by an unknown offset (and a small drift), and the camera adds its own unknown, constant
delay, so the check is a fit:

    camera_flip = a + b * injected + c * trace_latency        (trace_latency = trace_glass - injected)

`a` takes the clocks' offset and the camera's delay, `b` the drift (about 1). If the trace's latencies are right,
c is 1 and the residuals are the camera's frame quantization (at 60 frames a second, about 17 ms wide: an RMS near
5 ms). A c far from 1, or residuals much wider, says the trace's glass is off; what no fit can see is an error the same
for every flip (it hides in `a`).

Video only: the camera is opened by name with no audio device (screen.py's `NAME:none`), and nothing here lists,
opens or probes a microphone.

  camera.py run [--camera NAME] [--slow 3] [--region X,Y,W,H]    records, runs the scenario on the VAIO, analyzes
  camera.py analyze VIDEO --run RUN_DIR [--region X,Y,W,H] [--out DIR]  the fit from a recording and a run

`run` writes ~/dev/dross/results/vaio-perf-camera-STAMP/ with video.mkv, the run's directory beside it, luma.csv
(each frame's time and the region's mean brightness), flips.json and camera.md. The region is where the Terminal is
in the camera's picture; without --region it is the part of the picture whose brightness changes most."""
import argparse
import json
import re
import signal
import subprocess
import sys
import time
from datetime import datetime, timezone
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path[:0] = [str(HERE), str(HERE.parent)]
import marks  # noqa: E402
import scenarios  # noqa: E402
import screen  # noqa: E402  (vaio/screen.py: the camera by name, video only)

RESULTS = Path.home()/'dev/dross/results'


def record(camera, video, seconds):
    """ffmpeg recording the camera at 60 frames a second, 1280x720, until `seconds` or a signal."""
    command = ['ffmpeg', '-hide_banner', '-nostdin', '-f', 'avfoundation', '-framerate', '60', '-video_size', '1280x720',
               '-i', f'{camera}:none', '-an', '-t', str(seconds), '-c:v', 'libx264', '-preset', 'ultrafast', '-crf', '18',
               '-y', str(video)]
    log = open(video.with_suffix('.log'), 'ab')
    return subprocess.Popen(command, stdout=log, stderr=subprocess.STDOUT)


def luma(video, region, out):
    """Each frame's time (s, the video's clock) and the region's mean brightness (0-255), with ffmpeg's signalstats."""
    x, y, w, h = region
    command = ['ffmpeg', '-hide_banner', '-nostdin', '-i', str(video), '-vf',
               f'crop={w}:{h}:{x}:{y},signalstats,metadata=print:key=lavfi.signalstats.YAVG:file=-', '-f', 'null', '-']
    text = subprocess.run(command, capture_output=True, text=True, check=True).stdout
    rows, t = [], None
    for line in text.splitlines():
        m = re.search(r'pts_time:([\d.]+)', line)
        if m:
            t = float(m.group(1))
        m = re.search(r'YAVG=([\d.]+)', line)
        if m and t is not None:
            rows.append((t, float(m.group(1))))
    out.write_text('time_s,yavg\n' + ''.join(f'{t:.6f},{v:.3f}\n' for t, v in rows))
    return rows


def find_region(video):
    """Where the brightness changes most: the bounding box of the 160x90 picture's cells whose brightness varies
    by more than half the most-varying one's, scaled to the 1280x720 picture."""
    command = ['ffmpeg', '-hide_banner', '-nostdin', '-i', str(video), '-vf', 'scale=160:90,format=gray', '-f', 'rawvideo',
               '-']
    raw = subprocess.run(command, capture_output=True, check=True).stdout
    size = 160 * 90
    frames = [raw[i:i + size] for i in range(0, len(raw) - size + 1, size)]
    low, high = [255] * size, [0] * size
    for frame in frames:
        for i, v in enumerate(frame):
            if v < low[i]:
                low[i] = v
            if v > high[i]:
                high[i] = v
    spread = [h - l for h, l in zip(high, low)]
    cut = max(spread) / 2
    cells = [i for i, s in enumerate(spread) if s > cut]
    xs, ys = [i % 160 for i in cells], [i // 160 for i in cells]
    # Inside the box, a margin of one cell, so the edges' blur stays out.
    x0, x1, y0, y1 = min(xs) + 1, max(xs) - 1, min(ys) + 1, max(ys) - 1
    return (x0 * 8, y0 * 8, max(8, (x1 - x0) * 8), max(8, (y1 - y0) * 8))


def flips(rows):
    """Each change between the two levels: the time the brightness crossed the midpoint, between the two frames
    either side of it (linearly)."""
    values = sorted(v for _, v in rows)
    dark, bright = values[len(values) // 10], values[len(values) * 9 // 10]
    middle = (dark + bright) / 2
    out, state = [], None
    for (t0, v0), (t1, v1) in zip(rows, rows[1:]):
        now = 'bright' if v1 > middle else 'dark'
        if state is None:
            state = 'bright' if v0 > middle else 'dark'
        if now != state:
            share = (middle - v0) / (v1 - v0) if v1 != v0 else 1.0
            out.append({'time': t0 + share * (t1 - t0), 'to': now})
            state = now
    return out, {'dark': dark, 'bright': bright}


def trace_flips(run):
    """The trace's flips: each w or b key the injector wrote (its time) and its glass time, on the VAIO's clock."""
    run = Path(run)
    meta = json.loads((run/'run.json').read_text())
    trace = marks.Trace(marks.decode((run/'trace.bin').read_bytes()))
    scenario = next(s for s in meta['scenarios'] if s['name'] == 'camera')
    span = marks.scenario_marks(trace, marks.first_record(trace, meta))[scenario['number']]
    out = []
    for c in marks.chains(trace, span['start'], span['end']):
        if c['kind'] == 'key' and not c.get('release') and c.get('usage') in (0x1a, 0x05):  # w, b
            out.append({'to': 'bright' if c['usage'] == 0x1a else 'dark', 'injected': c['injected'] / 1e9,
                        'glass': c['glass'] / 1e9 if 'glass' in c else None})
    return out


def fit(camera_flips, trace_flips):
    """Least squares of camera = a + b * injected + c * latency over the flips both have, in order."""
    pairs = [(t, c) for t, c in zip(trace_flips, camera_flips) if t['glass'] is not None and t['to'] == c['to']]
    if len(pairs) < 5:
        return {'pairs': len(pairs), 'error': 'too few flips match'}
    t0 = pairs[0][0]['injected']
    rows = [(1.0, t['injected'] - t0, t['glass'] - t['injected']) for t, _ in pairs]
    ys = [c['time'] for _, c in pairs]
    # Normal equations, 3x3.
    ata = [[sum(r[i] * r[j] for r in rows) for j in range(3)] for i in range(3)]
    aty = [sum(r[i] * y for r, y in zip(rows, ys)) for i in range(3)]
    a = [row[:] + [v] for row, v in zip(ata, aty)]
    for i in range(3):
        p = max(range(i, 3), key=lambda k: abs(a[k][i]))
        a[i], a[p] = a[p], a[i]
        for k in range(3):
            if k != i:
                f = a[k][i] / a[i][i]
                a[k] = [x - f * y for x, y in zip(a[k], a[i])]
    coef = [a[i][3] / a[i][i] for i in range(3)]
    residuals = [y - (coef[0] + coef[1] * r[1] + coef[2] * r[2]) for r, y in zip(rows, ys)]
    rms = (sum(r * r for r in residuals) / len(residuals)) ** 0.5
    latencies = sorted(r[2] for r in rows)
    return {'pairs': len(pairs), 'offset_s': coef[0], 'drift': coef[1], 'latency_slope': round(coef[2], 3),
            'residual_rms_ms': round(rms * 1e3, 2), 'residual_max_ms': round(max(abs(r) for r in residuals) * 1e3, 2),
            'trace_latency_ms': {'min': round(latencies[0] * 1e3, 1), 'max': round(latencies[-1] * 1e3, 1)}}


def analyze(video, run, region, out):
    out.mkdir(parents=True, exist_ok=True)
    region = region or find_region(video)
    rows = luma(video, region, out/'luma.csv')
    seen, levels = flips(rows)
    traced = trace_flips(run)
    result = {'region': region, 'levels': levels, 'camera_flips': len(seen), 'trace_flips': len(traced),
              'fit': fit(seen, traced)}
    (out/'flips.json').write_text(json.dumps({**result, 'camera': seen, 'trace': traced}, indent=2) + '\n')
    f = result['fit']
    text = (f'# Camera check\n\nRegion {region} of the camera\'s 1280x720; {len(seen)} flips seen, {len(traced)} in the '
            f'trace, {f.get("pairs")} paired.\n\n')
    if 'error' in f:
        text += f'No fit: {f["error"]}.\n'
    else:
        text += (f'Latency slope {f["latency_slope"]} (1 if the trace\'s glass times are right); residuals RMS '
                 f'{f["residual_rms_ms"]} ms, max {f["residual_max_ms"]} ms (60 frames a second: about 5 ms RMS from '
                 f'the frames alone); the trace\'s latencies ran {f["trace_latency_ms"]["min"]} to '
                 f'{f["trace_latency_ms"]["max"]} ms.\n')
    (out/'camera.md').write_text(text)
    print(text)
    return result


def run(args):
    stamp = datetime.now(timezone.utc).strftime('%Y%m%dT%H%M%SZ')
    out = RESULTS/f'vaio-perf-camera-{stamp}'
    out.mkdir(parents=True)
    video = out/'video.mkv'
    if not screen.wait_for(args.camera, 0):
        raise SystemExit(f'the camera "{args.camera}" is not plugged in')
    # The scenario's length, and the boot of its script and the SSH round trips around it.
    seconds = args.seconds or round(scenarios.camera(1, args.slow).seconds()) + 60
    ffmpeg = record(args.camera, video, seconds)
    try:
        time.sleep(5)
        perf = subprocess.run([sys.executable, str(HERE/'perf.py'), 'run', '--target', args.target, '--scenarios',
                               'camera', '--label', 'camera', '--slow', str(args.slow), '--out', str(out/'run')])
        if perf.returncode:
            raise SystemExit('the scenario failed; the video is kept')
        time.sleep(3)
    finally:
        ffmpeg.send_signal(signal.SIGINT)
        ffmpeg.wait(timeout=60)
    return analyze(video, out/'run', args.region, out)


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = p.add_subparsers(dest='command', required=True)
    r = sub.add_parser('run')
    r.add_argument('--camera', default=screen.CAMERA)
    r.add_argument('--target', default='vaio')
    r.add_argument('--seconds', type=int, help='how long to record (default: the scenario and a minute)')
    r.add_argument('--slow', type=float, default=1.0)
    a = sub.add_parser('analyze')
    a.add_argument('video', type=Path)
    a.add_argument('--run', type=Path, required=True)
    a.add_argument('--out', type=Path)
    for q in (r, a):
        q.add_argument('--region', type=lambda s: tuple(int(v) for v in s.split(',')), help='X,Y,W,H in the 1280x720 picture')
    args = p.parse_args()
    if args.command == 'run':
        run(args)
    else:
        analyze(args.video, args.run, args.region, args.out or args.video.parent)


if __name__ == '__main__':
    main()
