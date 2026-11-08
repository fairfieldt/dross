#!/usr/bin/env python3
"""Build a complete Mac Pro 6,1 desktop bundle and new data tree; never installs or boots it.

Uses Indite's audited PCI profile (GPU 02/06, Ethernet 0c). An Enlight boot
requires a separate identity/PCI preflight. --firmware names a directory with
amdgpu/tahiti_*.bin and radeon/TAHITI_*.bin, not an existing desktop root.
The other options match deck/build-desktop.py. No credentials are enrolled.
"""
import importlib.util
import sys
from pathlib import Path

root = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(root / 'deck'))
spec = importlib.util.spec_from_file_location('desktop_builder', root / 'deck/build-desktop.py')
builder = importlib.util.module_from_spec(spec)
spec.loader.exec_module(builder)
if __name__ == '__main__':
    builder.main(profile='indite')
