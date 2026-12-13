#!/usr/bin/env python3
"""Time isolated warm launches on a running ordinary desktop. Never boots or installs a target."""
import argparse
import json
import os
import shlex
import time
from pathlib import Path

import marks
import perf


PHASE = {1: 'request', 2: 'catalog', 3: 'start', 4: 'image', 5: 'image_read', 6: 'image_ready',
         7: 'toolkit', 8: 'spawn', 9: 'spawned'}


def measure(shell, reader, seq, app, route):
    shell.run(f'close {shlex.quote(app)}', check=False)
    time.sleep(1.5)
    reader.read()
    first = reader.next
    command = f'open {app}' if route == 'open' else f': < /dev/open/{app}'
    now = time.monotonic()
    shell.run(f'echo 20 {seq} 0 3 > /dev/trace && {command}')
    host_ms = round(1000 * (time.monotonic() - now), 1)
    time.sleep(1)
    reader.read()
    decoded = marks.decode(reader.data)
    trace = marks.Trace(decoded)
    result = marks.launch_result(trace, dict(mark=seq, app=app, **{'pass': 'warm'}), first)
    if 'first_frame_ms' not in result:
        raise RuntimeError(f'{app} did not present a new window: {result}')
    boundary = next(m for m in decoded if m.number >= first and m.stage == 20 and m.id == seq)
    events = [m for m in decoded if m.number > boundary.number and m.stage == 21]
    counts = [m.arg for m in events if m.id == 5]
    return dict(**result, route=route, host_open_ack_ms=host_ms, image_reads=counts,
                phases_ms=[(PHASE.get(m.id, str(m.id)), round((m.time-boundary.time)/1e6, 3)) for m in events])


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('--target', choices=['vaio-vm', 'vaio'], default='vaio-vm')
    p.add_argument('--state', type=Path, default=Path(os.environ.get('DROSS_PLATFORM_STATE', Path.home()/'.local/state/dross/platforms')))
    p.add_argument('--out', type=Path, required=True)
    p.add_argument('--rounds', type=int, default=5)
    p.add_argument('--app', choices=['terminal', 'notepad', 'settings'], default='terminal')
    p.add_argument('--routes', choices=['paired', 'open'], default='paired')
    args = p.parse_args()
    argv, session = perf.session_ssh(args.target, args.state)
    shell = perf.Shell(argv)
    args.out.mkdir(parents=True, exist_ok=False)
    reader = perf.Reader(shell)
    rows = []
    try:
        for i in range(args.rounds):
            routes = (['open', 'direct'][::(-1 if i % 2 else 1)] if args.routes == 'paired' else ['open'])
            for route in routes:
                row = measure(shell, reader, 1200 + len(rows), args.app, route)
                rows.append(row)
                print(json.dumps(row), flush=True)
    finally:
        (args.out/'trace.bin').write_bytes(reader.data)
        (args.out/'trial.json').write_text(json.dumps(dict(source=session['source'], lost=reader.lost,
                                                          target=args.target, rows=rows), indent=2)+'\n')
    if reader.lost:
        raise SystemExit(f'{reader.lost} missing trace records')


if __name__ == '__main__':
    main()
