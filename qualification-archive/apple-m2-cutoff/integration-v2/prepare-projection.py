#!/usr/bin/env python3
"""Freeze an unapplied cutoff overlay and isolated root-controlled build source."""
import argparse
import difflib
import hashlib
import json
from pathlib import Path
import subprocess
import time

ROOT=Path(__file__).resolve().parents[4]
HERE=Path(__file__).resolve().parent
OVERLAY=HERE/'overlay'
def sha(p):return hashlib.sha256(p.read_bytes()).hexdigest()
def main():
    ap=argparse.ArgumentParser(description=__doc__)
    ap.add_argument('--work',type=Path,required=True)
    ap.add_argument('--evidence',type=Path,required=True)
    a=ap.parse_args();work=a.work.resolve();e=a.evidence.resolve()
    if work.exists()or not work.is_relative_to(ROOT/'target'):ap.error('--work must be new under this checkout target/')
    if e.exists()or'results'not in e.parts or'target'in e.parts:ap.error('--evidence must be new persistent results/')
    e.mkdir(parents=True);work.mkdir(parents=True)
    paths=sorted(str(p.relative_to(OVERLAY))for p in OVERLAY.rglob('*')if p.is_file())
    changes=[];patch=[]
    for rel in paths:
        src=ROOT/rel;dst=OVERLAY/rel;old=src.read_text()if src.exists()else'';new=dst.read_text()
        if old==new:continue
        changes.append({'path':rel,'before_sha256':sha(src)if src.exists()else None,'after_sha256':sha(dst),'bytes':dst.stat().st_size})
        patch.append('diff --git a/'+rel+' b/'+rel+'\n')
        if not src.exists():patch.append('new file mode 100644\n')
        patch.extend(difflib.unified_diff(old.splitlines(keepends=True),new.splitlines(keepends=True),fromfile='a/'+rel if src.exists()else'/dev/null',tofile='b/'+rel))
    patch_path=HERE/'integration.patch';patch_path.write_text(''.join(patch))
    check=subprocess.run(['git','apply','--check',str(patch_path)],cwd=ROOT,capture_output=True,text=True)
    (e/'apply-check.log').write_text(check.stdout+check.stderr);assert check.returncode==0
    (e/'patch-sources.json').write_text(json.dumps({'patch':str(patch_path),'sha256':sha(patch_path),'paths':changes},indent=2)+'\n')
    source_before={}
    groups=['dross/kernel','dross/abi','dross/bootinfo','dross/pmm','dross/acpi','dross/acpi-runtime','dross/user/deck-power','dross/user/rt','dross/user/init']
    copied=[]
    for rel in groups:
        copied.extend(p for p in(ROOT/rel).rglob('*')if p.is_file()and not any(q in {'target','.git','__pycache__'}for q in p.relative_to(ROOT).parts))
    copied.extend(ROOT/rel for rel in ['dross/.cargo/config.toml','dross/user/user.ld','dross/aarch64/image.py','dross/rv64/module.py','dross/rv64/pack.py'])
    for p in sorted(set(copied)):
        rel=str(p.relative_to(ROOT));data=p.read_bytes();source_before[rel]=hashlib.sha256(data).hexdigest()
        out=work/rel;out.parent.mkdir(parents=True,exist_ok=True);out.write_bytes(data)
    for rel in paths:
        out=work/rel;out.parent.mkdir(parents=True,exist_ok=True);out.write_bytes((OVERLAY/rel).read_bytes())
    workspace=work/'dross/Cargo.toml'
    workspace.write_text('''# Generated minimal source projection; production source files are unchanged.
[workspace]
members=["kernel","abi","bootinfo","pmm","acpi","acpi-runtime","user/deck-power","user/rt","user/init"]
resolver="2"
[profile.dev]
panic="abort"
[profile.release]
panic="abort"
debug="line-tables-only"
''')
    commands=[]
    for label,manifest in [('workspace',workspace),('client',work/'dross/user/apple-audio/tools/cutoff-check/native/Cargo.toml')]:
        cmd=['cargo','generate-lockfile','--offline','--manifest-path',str(manifest)]
        start=time.monotonic()
        with(e/('resolve-'+label+'.log')).open('w')as log:p=subprocess.run(cmd,cwd=work,stdout=log,stderr=subprocess.STDOUT,timeout=60)
        commands.append({'argv':cmd,'status':p.returncode,'elapsed_seconds':time.monotonic()-start});assert p.returncode==0
    changed=[rel for rel,before in source_before.items()if sha(ROOT/rel)!=before]
    assert not changed,changed
    for item in changes:
        assert sha(OVERLAY/item['path'])==item['after_sha256']
        if item['before_sha256']is not None:assert sha(ROOT/item['path'])==item['before_sha256']
        else:assert not(ROOT/item['path']).exists()
    hashes={str(p.relative_to(work)):sha(p)for p in sorted(work.rglob('*'))if p.is_file()}
    receipt={'scope':'UNAPPLIED complete integration proposal. This command copies source and resolves offline locks only; no kernel/client build, QEMU or hardware. Root controls subsequent build/run.','projection':str(work),'patch':str(patch_path),'patch_sha256':sha(patch_path),'patch_sources_sha256':sha(e/'patch-sources.json'),'base_sources':source_before,'source_changes':changed,'source_hashes':hashes,'generated_workspace':str(workspace),'commands':commands}
    (e/'projection.json').write_text(json.dumps(receipt,indent=2)+'\n')
    print(json.dumps({'patch_sha256':sha(patch_path),'patch_paths':len(changes),'projection':str(work),'projection_manifest':str(e/'projection.json'),'projection_manifest_sha256':sha(e/'projection.json'),'source_files':len(hashes)},indent=2))
if __name__=='__main__':main()
