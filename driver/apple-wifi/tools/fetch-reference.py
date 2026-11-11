#!/usr/bin/env python3
"""Fetch the explicit, bounded, pinned primary-source input for qualification."""
import argparse, concurrent.futures, hashlib, json, pathlib, urllib.request

def main():
    p=argparse.ArgumentParser();p.add_argument('--output',type=pathlib.Path,required=True)
    a=p.parse_args();a.output.mkdir(parents=True,exist_ok=True)
    manifest=json.loads((pathlib.Path(__file__).resolve().parent.parent/'UPSTREAM.json').read_text())
    def fetch(item):
        path,record=item;destination=a.output/pathlib.PurePosixPath(path).name
        if destination.exists():data=destination.read_bytes()
        else:data=urllib.request.urlopen(record['url'],timeout=30).read()
        if len(data)!=record['bytes'] or hashlib.sha256(data).hexdigest()!=record['sha256']:raise ValueError('source identity '+path)
        if not destination.exists():destination.write_bytes(data)
    list(concurrent.futures.ThreadPoolExecutor(max_workers=4).map(fetch,manifest['files'].items()))
    print('verified',len(manifest['files']),'pinned primary inputs at',a.output)

if __name__=='__main__':main()
