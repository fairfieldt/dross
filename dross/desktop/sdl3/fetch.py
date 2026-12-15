#!/usr/bin/env python3
"""Puts the pinned SDL 3 source in this checkout's target/ and prints its directory (OSCAR_SDL3_SOURCE)."""
import json
from pathlib import Path
import sys

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
sys.path.insert(0, str(HERE.parents[1] / 'tools'))
import pinned


def fetch():
    pin = json.loads((HERE / 'upstream.json').read_text())
    return pinned.source_tree(pin['url'], pin['sha256'], ROOT / 'target/sdl3', f"SDL3-{pin['version']}")


if __name__ == '__main__':
    print(fetch())
