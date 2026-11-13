#!/usr/bin/env python3
"""Fetch exact Linux v6.12 SCM/MDT source from its verified kernel.org archive."""
import argparse,hashlib,json,tarfile,urllib.request
from pathlib import Path
p=argparse.ArgumentParser(description=__doc__);p.add_argument('--out',type=Path,required=True);a=p.parse_args()
entries=json.loads((Path(__file__).resolve().parents[1]/'UPSTREAM.json').read_text());a.out.mkdir(parents=True,exist_ok=True)
if all((a.out/e['path']).is_file() and hashlib.sha256((a.out/e['path']).read_bytes()).hexdigest()==e['sha256'] for e in entries):raise SystemExit(0)
archive=a.out/'linux-6.12.tar.xz';print('Downloading pinned Linux v6.12 archive',flush=True)
urllib.request.urlretrieve('https://cdn.kernel.org/pub/linux/kernel/v6.x/linux-6.12.tar.xz',archive)
if hashlib.sha256(archive.read_bytes()).hexdigest()!='b1a2562be56e42afb3f8489d4c2a7ac472ac23098f1ef1c1e40da601f54625eb':raise ValueError('archive digest mismatch')
with tarfile.open(archive) as t:
 for e in entries:
  data=t.extractfile('linux-6.12/'+e['path']).read()
  if len(data)!=e['bytes'] or hashlib.sha256(data).hexdigest()!=e['sha256']:raise ValueError(e['path'])
  path=a.out/e['path'];path.parent.mkdir(parents=True,exist_ok=True);path.write_bytes(data)
archive.unlink()
