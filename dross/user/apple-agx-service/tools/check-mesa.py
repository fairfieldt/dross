#!/usr/bin/env python3
"""Qualify the pointer-free projection against real pinned Mesa C structures, CPU only."""
import argparse
import hashlib
import json
from pathlib import Path
import subprocess

HERE=Path(__file__).resolve().parents[1]
EXPECTED='69fe416b7294dfec4794217bd11379effd53caff4e86010bb803f1b34bdf5e89'

def sha(path):
    with path.open('rb') as stream:
        return hashlib.file_digest(stream,'sha256').hexdigest()

def main():
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument('--mesa',type=Path,required=True)
    p.add_argument('--work',type=Path,required=True)
    p.add_argument('--evidence',type=Path,required=True)
    a=p.parse_args();work=a.work.resolve();evidence=a.evidence.resolve()
    work.mkdir(parents=True,exist_ok=False);evidence.mkdir(parents=True,exist_ok=False)
    headers=a.mesa.resolve()/'include/drm-uapi'
    assert sha(headers/'asahi_drm.h')==EXPECTED,'unexpected Mesa Asahi UAPI'
    commands=[]
    def run(name,command):
        commands.append(command)
        with (evidence/name).open('xb') as log:
            subprocess.run(command,stdout=log,stderr=subprocess.STDOUT,check=True)
    fixture=work/'fixture'
    run('host-compile.log',['cc','-std=c11','-I',str(headers),str(HERE/'tests/mesa-fixture.c'),'-o',str(fixture)])
    paths=[work/name for name in ['bind.bin','sync.bin','compute.bin']]
    run('layouts.json',[str(fixture),*[str(path) for path in paths]])
    run('projection.log',['cargo','run','--locked','--offline','--manifest-path',str(HERE/'Cargo.toml'),'--target-dir',str(work/'cargo'),'--example','inspect_mesa','--',*[str(path) for path in paths]])
    result={'passed':True,'hardware_operations':0,'header_sha256':EXPECTED,'commands':commands,'inputs':{str(path):sha(path) for path in [HERE/'src/wire.rs',HERE/'tests/mesa-fixture.c',HERE/'examples/inspect_mesa.rs',*paths]}}
    (evidence/'result.json').write_text(json.dumps(result,indent=2)+'\n');print(json.dumps(result,indent=2))

if __name__=='__main__':main()
