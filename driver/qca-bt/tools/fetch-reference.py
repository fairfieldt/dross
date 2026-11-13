#!/usr/bin/env python3
"""Fetch the pinned Linux files of UPSTREAM.json, checking size and SHA-256 before saving."""
import argparse, hashlib, json, urllib.request
from pathlib import Path
p=argparse.ArgumentParser(description=__doc__)
p.add_argument('--out',type=Path,required=True)
a=p.parse_args()
for entry in json.loads((Path(__file__).resolve().parents[1]/'UPSTREAM.json').read_text()):
    target=a.out/entry['path']
    if target.exists() and hashlib.sha256(target.read_bytes()).hexdigest()==entry['sha256']:continue
    data=urllib.request.urlopen(urllib.request.Request(entry['url'],headers={'User-Agent':'dross-qca-bt/1.0'}),timeout=60).read()
    if len(data)!=entry['bytes'] or hashlib.sha256(data).hexdigest()!=entry['sha256']:raise ValueError(entry['path'])
    target.parent.mkdir(parents=True,exist_ok=True);target.write_bytes(data)
    print(entry['path'])
