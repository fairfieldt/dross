#!/usr/bin/env python3
"""Freeze a guarded RAM-only loader and three bounded preparation/failure controls."""
import argparse
import json
from pathlib import Path
import subprocess
from m1n1_guard import GUARD
from ram_guard import sha
from standalone import payload

ROOT=Path(__file__).resolve().parents[3]


def main():
    p=argparse.ArgumentParser(description=__doc__);p.add_argument('--tools',type=Path,required=True);p.add_argument('--desktop',type=Path,required=True);p.add_argument('--out',type=Path,required=True);a=p.parse_args()
    for path in (a.tools,a.desktop,a.out):
        if not path.resolve().is_relative_to(ROOT/'dross/target'):raise ValueError('owned target paths required')
    if a.out.exists():raise ValueError('new output required')
    if subprocess.check_output(['git','status','--porcelain'],cwd=ROOT,text=True).strip():raise ValueError('clean frozen source required')
    host=json.loads((a.tools/'host-tools.json').read_text())
    if host.get('dross_ram_guard')!=GUARD:raise ValueError('guarded loader required')
    boot=(a.tools/'vendor/m1n1/build/m1n1.bin').read_bytes();dtb=(a.tools/'t8112-j413.dtb').read_bytes()
    if sha(boot)!=host['m1n1_sha256'] or sha(dtb)!=host['dtb_sha256']:raise ValueError('tools changed')
    old=json.loads((a.desktop/'manifest.json').read_text());image=(a.desktop/'kernel.Image').read_bytes();bundle=(a.desktop/'desktop.bundle').read_bytes()
    for name,data in [('kernel.Image',image),('desktop.bundle',bundle)]:
        if sha(data)!=old['files'][name]['sha256']:raise ValueError('frozen desktop mismatch')
    a.out.mkdir(parents=True);files={}
    for case in ('boot','before','after','prepare-fail'):
        template=a.out/(case+'.dtb');template.write_bytes(dtb)
        if case!='boot':subprocess.run(['fdtput','-t','s',template,'/','dross,ram-guard-control',case],check=True)
        name=case+'.bin';data=boot+payload(image,template.read_bytes(),bundle);(a.out/name).write_bytes(data)
        files[name]={'bytes':len(data),'sha256':sha(data)};template.unlink()
    record={'guard':GUARD,'qualification':'RAM-only candidate; not installed or physically qualified','source':subprocess.check_output(['git','rev-parse','HEAD'],cwd=ROOT,text=True).strip(),
            'loader_sha256':sha(boot),'host_tools_sha256':sha((a.tools/'host-tools.json').read_bytes()),'desktop_manifest_sha256':sha((a.desktop/'manifest.json').read_bytes()),
            'unchanged_desktop_source':old['source'],'kernel_sha256':sha(image),'bundle_sha256':sha(bundle),'files':files,
            'controls':{'before':1,'prepare-fail':3,'after':2},'watchdog':'external 24MHz primary alarm1440000000 ctl4; never fed/rearmed/cleared by guarded loader',
            'remaining':'Physical RAM qualification, actual native progress/RTC/SMC custody, disk persistence, private host keys, install and rollback remain unqualified'}
    (a.out/'ram-qualification.json').write_text(json.dumps(record,indent=2)+'\n')
    (a.out/'manifest.json').write_text(json.dumps(record,indent=2)+'\n')

if __name__=='__main__':main()
