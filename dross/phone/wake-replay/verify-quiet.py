#!/usr/bin/env python3
"""File-only controls at the observed A6003 peak. Never opens an audio device.
Quantize down to signed s16 before the real 48 kHz frontend; multiplying a float
file after normalization would not exercise the loss of resolution at -56 dBFS.
"""
from pathlib import Path
import argparse,array,subprocess,sys
p=argparse.ArgumentParser(description=__doc__);p.add_argument('bundle',type=Path);root=p.parse_args().bundle.resolve(); positives={'browser-samantha','browser-unpaused'}; negatives={'negated','negated-long','wrong-app','reversed','silence','wrong-wake','phrase','browser-only','oscar-only','close-browser','interrupted','long-gap','near-austin','near-oliver','unrelated'}
for name in sorted(positives|negatives):
    file=root/(name+'.pcm');pcm=array.array('h');pcm.frombytes(file.read_bytes());peak=max(1,*map(abs,pcm));pcm=(pcm+array.array('h',[0])*52800)[:52800]
    if sys.byteorder!='little':raise RuntimeError('little-endian s16 fixture required')
    for db in (0,-36,-48,-56,-64):
        target=round(32767*10**(db/20));mono=array.array('h',(round(x*target/peak) for x in pcm));pcm48=array.array('h',(x for x in mono for _ in range(3)))
        run=subprocess.run([root/'wake-replay','--check-browser','--pcm-48k'],cwd=root,input=pcm48.tobytes(),capture_output=True)
        print(f'{name} at {db} dBFS: {run.returncode}',flush=True)
        if run.returncode not in (0,3) or (run.returncode==0)!=(name in positives): raise SystemExit(f'unexpected verdict: {name} at {db} dBFS')
