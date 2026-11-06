#!/usr/bin/env python3
"""A disk with a volatile write cache, for qemu-test.sh's power cut: linux/rwfs/nbddisk.py over an image, until killed, when
what wasn't flushed is gone. usage: volatile-disk.py IMAGE SOCKET"""
import os
import signal
import sys

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "..", "..", "linux", "rwfs"))
import nbddisk

disk = nbddisk.Disk(sys.argv[1], sys.argv[2])


def finish(_signal, _frame):
    print(f"volatile disk: {disk.writes} writes, {disk.flushes} flushes, {len(disk.pending)} writes lost", flush=True)
    os._exit(0)


signal.signal(signal.SIGTERM, finish)
signal.pause()
