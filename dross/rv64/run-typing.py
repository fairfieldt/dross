#!/usr/bin/env python3
"""Finite scripted typing run. Board mode requires gpuq plus unmatched-board lock.

Leaves Five powered and halted after Ctrl-D cleanup. Builds no disks or filesystem.
"""
import argparse
from pathlib import Path
import selectors
import subprocess
import sys
import time
import netboot
from pack import pack
p=argparse.ArgumentParser(description=__doc__)
p.add_argument('--image',type=Path,required=True)
p.add_argument('--out',type=Path,required=True)
p.add_argument('--port',help='board UART; omitted for QEMU')
p.add_argument('--seconds',type=int,default=600)
p.add_argument('--initrd',type=Path,help='optional GL module bundle')
p.add_argument('--completion-marker',default='compositor-cost all rows flushed')
a=p.parse_args()
if a.initrd and not a.port: p.error('GL bundles require --port; the QEMU check is CPU-only')
a.out.mkdir(parents=True,exist_ok=False)
marker=a.completion_marker.encode()
if a.port:
    cmd=[sys.executable,str(Path(__file__).with_name('run-unmatched.py')),str(a.image),'--port',a.port,'--log',str(a.out/'uart.log'),'--expect',marker.decode(),'--live','--timeout',str(a.seconds)]
    if a.initrd: cmd += ['--initrd',str(a.initrd)]
    try:
        subprocess.run(cmd,check=True)
    finally:
        # Even a failed benchmark must leave no running disposable consumer.
        with (a.out/'stop.log').open('wb') as log:
            console=netboot.Console(a.port,log)
            try:
                console.write(b'\x04')
                console.until(b'rv64: shutdown unavailable; halted (success)',60)
            finally: console.close()
    if a.initrd:
        text=(a.out/'uart.log').read_bytes()
        assert b'windowd graphics: AMD CEDAR' in text, 'GL run did not use Cedar'
        assert b'using the CPU compositor' not in text and b'GPU stalled' not in text
    # run-unmatched preserves an immutable boot snapshot beside its logs.
    # The guest is now halted; retain hashes/logs and remove rebuildable images.
    for suffix in ('.Image', '.initrd'):
        snapshot=(a.out/'uart.log').with_suffix(suffix)
        if snapshot.exists(): snapshot.unlink()
else:
    seat=a.out/'seat-test';seat.write_bytes(b'typing')
    bundle=a.out/'bundle';pack(bundle,[('init',a.image.parent/'rv-desktop.elf'),('seat-test',seat)],include_entropy=False)
    cmd=['qemu-system-riscv64','-machine','virt','-cpu','sifive-u54','-smp','4','-m','2G','-kernel',str(a.image),'-initrd',str(bundle),'-nographic','-monitor','none','-no-reboot','-nic','none']
    proc=subprocess.Popen(cmd,stdin=subprocess.PIPE,stdout=subprocess.PIPE,stderr=subprocess.STDOUT)
    capture=bytearray();sent=False
    try:
        sel=selectors.DefaultSelector();sel.register(proc.stdout,selectors.EVENT_READ)
        deadline=time.monotonic()+a.seconds
        with (a.out/'uart.log').open('wb') as log:
            while time.monotonic()<deadline:
                if not sel.select(1):
                    if proc.poll() is not None:break
                    continue
                chunk=proc.stdout.read1(65536)
                if not chunk:break
                log.write(chunk);log.flush();capture.extend(chunk)
                if marker in capture and not sent:
                    proc.stdin.write(b'\x04');proc.stdin.flush();sent=True
                if b'rv64: shutdown unavailable; halted (success)' in capture:break
        assert marker in capture and b'typing-cost all checks passed' in capture and b'rv-desktop: compositor, terminal and surface reclamation PASS' in capture, capture[-3000:].decode(errors='replace')
        assert b'panic on cpu' not in capture and b'halted (failure)' not in capture
        assert proc.wait(timeout=5)==0, 'QEMU failed after diagnostic completion'
    finally:
        proc.terminate()
        try:proc.wait(timeout=5)
        except subprocess.TimeoutExpired:proc.kill();proc.wait()
print('typing scripted run and cleanup passed')
