#!/usr/bin/env python3
"""Touch latency on a running phone, read from its kernel log over SSH (/usr/bin/kmsg).

Both touch paths log the same line from the window server (desktop/native windowd.rs, oscar_desktop::latency) once
per 256 touch frames: the time from a frame's report (`TouchFrame::time`, set by its driver when it read the sensor)
to the window server reading it off the seat. The kernel path (the kernel's touch session, polled every 12.5 ms by
qcom-touchd and passed on by oscar-touch-seat) and the userland driver (qcom-touchd reading one report per attention
interrupt and writing the seat itself) are timed by the same code. phone/touch-latency-windowd carries that code on
main for the kernel path.

What the log cannot show: how long the kernel path waits for its next poll after the sensor has a report (0 to
12.5 ms, its poll period). The userland driver also logs its interrupt-wake-to-seat time, which starts once its thread
runs after the interrupt.

Drag a finger on the screen for a few seconds (256 frames is about three seconds of contact), then run:

    python3 dross/phone/touch_latency.py --host 'fe80::64:72ff:fe6f:7373%en7' --key KEY --out results/.../NAME.json
    python3 dross/phone/touch_latency.py --compare kernel.json userland.json
"""
import argparse
import json
from pathlib import Path
import re
import subprocess
import sys

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / 'desktop/tools'))

WINDOWD = re.compile(r'windowd: touch report-to-seat us p50 (\d+) p95 (\d+) max (\d+) over (\d+) frames')
TOUCHD = re.compile(r'qcom-touchd: wake-to-seat us p50 (\d+) p95 (\d+) max (\d+) over (\d+) frames '
                    r'\((\d+) interrupts, (\d+) idle checks\)')
# Which driver ran: the userland one says its run number; the kernel path's says its sensor power was held.
USERLAND = re.compile(r'qcom-touchd: run \d+')
KERNEL = re.compile(r'qcom-touchd: sensor power held')


def windows(pattern, text):
    return [dict(p50=int(m[1]), p95=int(m[2]), max=int(m[3]), frames=int(m[4]),
                 **({'interrupts': int(m[5]), 'idle_checks': int(m[6])} if m.lastindex >= 6 else {}))
            for m in pattern.finditer(text)]


def summary(rows):
    """Across windows: the median of their medians, the largest p95 and max, and the frames counted."""
    if not rows:
        return None
    p50s = sorted(r['p50'] for r in rows)
    return {'windows': len(rows), 'frames': sum(r['frames'] for r in rows), 'p50_median_us': p50s[(len(p50s) - 1) // 2],
            'p95_worst_us': max(r['p95'] for r in rows), 'max_us': max(r['max'] for r in rows)}


def parse(text):
    path = 'userland' if USERLAND.search(text) else 'kernel' if KERNEL.search(text) else 'unknown'
    seat, driver = windows(WINDOWD, text), windows(TOUCHD, text)
    result = {'path': path, 'report_to_seat': summary(seat), 'report_to_seat_windows': seat}
    if driver:
        result['driver_wake_to_seat'] = summary(driver)
        result['driver_windows'] = driver
    if path == 'kernel':
        result['unmeasured'] = 'the wait for the next poll after a report is ready: 0 to 12.5 ms'
    return result


def read_log(host, key, port):
    import ship
    if key:
        ship.ssh_options.extend(['-i', str(Path(key).resolve()), '-o', 'IdentitiesOnly=yes'])
        ship.known_hosts[0] = Path(key).resolve().parent / 'known_hosts'
    if port:
        ship.ssh_options.extend(['-p', str(port)])
    return ship.remote(host, '/usr/bin/kmsg', capture_output=True, text=True).stdout


def describe(result):
    seat = result.get('report_to_seat')
    lines = [f"{result['path']}: report-to-seat " + (
        f"p50 {seat['p50_median_us']} us, p95 {seat['p95_worst_us']} us, max {seat['max_us']} us "
        f"over {seat['frames']} frames" if seat else 'no windows logged (touch the screen longer)')]
    if result.get('driver_wake_to_seat'):
        d = result['driver_wake_to_seat']
        lines.append(f"  driver wake-to-seat p50 {d['p50_median_us']} us, p95 {d['p95_worst_us']} us")
    if result.get('unmeasured'):
        lines.append(f"  not measured: {result['unmeasured']}")
    return '\n'.join(lines)


def compare(a, b):
    return describe(a) + '\n' + describe(b)


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument('--host', help="the phone's address, as ship.py takes it")
    p.add_argument('--key', help="root's private key for that image, if ssh doesn't offer it")
    p.add_argument('--port', type=int)
    p.add_argument('--log', type=Path, help='a saved kernel log instead of the phone')
    p.add_argument('--out', type=Path, help='write the result here (JSON) and the log beside it')
    p.add_argument('--compare', nargs=2, type=Path, metavar=('A', 'B'), help='compare two results')
    a = p.parse_args()
    if a.compare:
        print(compare(*(json.loads(f.read_text()) for f in a.compare)))
        return
    if not (a.host or a.log):
        p.error('--host or --log')
    text = a.log.read_text() if a.log else read_log(a.host, a.key, a.port)
    result = parse(text)
    if a.out:
        a.out.parent.mkdir(parents=True, exist_ok=True)
        a.out.write_text(json.dumps(result, indent=2) + '\n')
        if not a.log:
            a.out.with_suffix('.log').write_text(text)
    print(describe(result))


if __name__ == '__main__':
    main()
