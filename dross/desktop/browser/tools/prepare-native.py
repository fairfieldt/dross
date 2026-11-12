#!/usr/bin/env python3
"""Prepare the private native engine sources with checked-in patch provenance."""
import argparse
from pathlib import Path

from native_sources import AVAILABLE_COMPONENTS, COMPONENTS, prepare_components, source_locks

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument('--component', action='append', choices=AVAILABLE_COMPONENTS, help='Prepare only these independent components')
parser.add_argument('--out', type=Path, required=True, help='Fresh source evidence directory outside target/')
args = parser.parse_args()
out = args.out.resolve()
if 'target' in out.parts:
    parser.error('source evidence belongs outside target/')
components = args.component or COMPONENTS
with source_locks(components):
    prepare_components(components, out)
