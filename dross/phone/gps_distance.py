#!/usr/bin/env python3
"""Add distance from the private reference to a captured run, and nothing else.

The timeline holds accuracy, satellite counts and timings; the coordinates stay
in the reference file outside Git and in the raw dumps that are its source.
This adds one derived number per sample - how far the reported position was from
the reference fix - so a later Dross fix can be compared with the same yardstick
without anyone having to put a coordinate in a log or a message.
"""
import argparse
import json
import math
import re
from pathlib import Path

LAST = re.compile(r"last location=Location\[gps\s+(-?\d+\.\d+),(-?\d+\.\d+)\s+hAcc=([\d.]+)", re.I)


def ground_metres(a, b):
    """Great-circle distance; the heights differ by more than the errors do."""
    lat1, lon1 = (math.radians(float(v)) for v in a)
    lat2, lon2 = (math.radians(float(v)) for v in b)
    have = math.sin((lat2 - lat1) / 2) ** 2 + math.cos(lat1) * math.cos(lat2) * math.sin((lon2 - lon1) / 2) ** 2
    return 6371000.0 * 2 * math.atan2(math.sqrt(have), math.sqrt(1 - have))


def main():
    p = argparse.ArgumentParser(description=__doc__.split('\n')[0])
    p.add_argument('--run', type=Path, required=True, help='A run directory with timeline.json and raw/')
    p.add_argument('--reference', type=Path, required=True, help='The private reference the run is measured from')
    a = p.parse_args()
    reference = json.loads(a.reference.read_text())['position_wgs84'].split(',')
    timeline = json.loads((a.run / 'timeline.json').read_text())
    done = 0
    for sample in timeline['samples']:
        dump = a.run / 'raw' / f"location-{int(sample['t']):05d}.txt"
        if not dump.exists():
            continue
        match = LAST.search(dump.read_text())
        if not match:
            continue
        sample['distance_m'] = round(ground_metres((match.group(1), match.group(2)), reference), 1)
        done += 1
    # The first fix is the number that matters for a later comparison.
    if timeline.get('first_fix'):
        for sample in reversed(timeline['samples']):
            if sample.get('first_fix'):
                timeline['first_fix']['distance_m'] = sample.get('distance_m')
                break
    (a.run / 'timeline.json').write_text(json.dumps(timeline, indent=2) + '\n')
    print(json.dumps({'run': a.run.name, 'samples_with_distance': done,
                      'first_fix': timeline.get('first_fix')}))


if __name__ == '__main__':
    main()
