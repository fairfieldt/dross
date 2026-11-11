#!/usr/bin/env python3
"""Recreate the exact isolated DART source projection from Git and its patch."""
import argparse,hashlib,json,shutil,subprocess
from pathlib import Path
REPO=Path(__file__).resolve().parents[5]
HERE=Path(__file__).resolve().parent
def sha(data):return hashlib.sha256(data).hexdigest()
def main():
 p=argparse.ArgumentParser(description=__doc__);p.add_argument('--work',type=Path,required=True);a=p.parse_args();work=a.work.resolve()
 assert not work.exists()and work.is_relative_to(REPO/'target')and work!=REPO/'target'
 manifest=json.loads((HERE/'native-v1-inputs.json').read_text());patch=HERE/'native-v1.patch';lock=HERE/'projection-Cargo.lock'
 assert sha(patch.read_bytes())==manifest['patch_sha256']and sha(lock.read_bytes())==manifest['projection_lock_sha256']
 work.mkdir(parents=True)
 for rel,digest in manifest['baseline_sources'].items():
  path=Path(rel);assert not path.is_absolute()and'..'not in path.parts
  data=subprocess.check_output(['git','-C',str(REPO),'show',manifest['base_commit']+':'+rel]);assert sha(data)==digest,rel
  target=work/path;target.parent.mkdir(parents=True,exist_ok=True);target.write_bytes(data)
 config=work/'dross/Cargo.toml';text=config.read_text();start=text.index('members = [');end=text.index('\n',start);text=text[:start]+'members = '+json.dumps(manifest['workspace_members'])+text[end:];config.write_text(text)
 shutil.copy2(lock,work/'dross/Cargo.lock')
 subprocess.run(['patch','-p1','-i',str(patch)],cwd=work,check=True)
 for rel,digest in manifest['patched_sources'].items():assert sha((work/rel).read_bytes())==digest,rel
 print('Prepared exact isolated source; main runtime/kernel/ABI/workspaces unchanged.')
if __name__=='__main__':main()
