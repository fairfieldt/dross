#!/usr/bin/env python3
"""The AArch64 browser build: build.py --arch aarch64 with the same arguments."""
import os
from pathlib import Path
import sys

here = Path(__file__).resolve().parent
os.execv(sys.executable, [sys.executable, str(here/'build.py'), '--arch', 'aarch64', *sys.argv[1:]])
