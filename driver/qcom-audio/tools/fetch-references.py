#!/usr/bin/env python3
"""Fetch exact public source references for the independent C wire oracle."""
import argparse,hashlib,json,pathlib,urllib.request
p=argparse.ArgumentParser();p.add_argument('destination',type=pathlib.Path);a=p.parse_args()
manifest=json.loads((pathlib.Path(__file__).resolve().parents[1]/'PROVENANCE.json').read_text())
for name,source in manifest.items():
 for f in source['files']:
  target=a.destination/name/f['path']
  data=target.read_bytes() if target.exists() else urllib.request.urlopen(f['url'],timeout=30).read()
  if hashlib.sha256(data).hexdigest()!=f['sha256']:raise RuntimeError('source digest mismatch: '+f['path'])
  target.parent.mkdir(parents=True,exist_ok=True);target.write_bytes(data)
print('Verified',sum(len(x['files']) for x in manifest.values()),'public source references')
