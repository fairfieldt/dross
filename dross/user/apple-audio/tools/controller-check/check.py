#!/usr/bin/env python3
"""Compile pinned Linux controller probe, reset and divider over RAM."""
import argparse
import hashlib
import json
from pathlib import Path
import re
import subprocess

ROOT=Path(__file__).resolve().parents[5]
SOURCES={'AsahiLinux-i2c-pasemi-core.c':'79fba3545729becc1c42f9706f01e5fd782dc06b152a219739d07ca5eeb98181','AsahiLinux-i2c-pasemi-platform.c':'39c368ba1d90b872dadbac150716d5bf2b42cd034eee39cbe278eb91c148edf6','AsahiLinux-i2c-pasemi-core.h':'32b28fdab60a3ea4dff9a9e5458e9b114f503bbf7fc6be3098efe98ddebbe426'}
def sha(p):return hashlib.sha256(p.read_bytes()).hexdigest()
def block(text,name):
 start=text.index(name);brace=text.index('{',start);depth=1;end=brace+1
 while depth:depth+=(text[end]=='{')-(text[end]=='}');end+=1
 return text[start:end]
def main():
 p=argparse.ArgumentParser(description=__doc__)
 for name in['reference','work','out']:p.add_argument('--'+name,type=Path,required=True)
 a=p.parse_args();work,out=a.work.resolve(),a.out.resolve()
 if work.exists()or not work.is_relative_to(ROOT/'target'):p.error('--work must be NEW under this checkout target/')
 if out.exists()or 'results'not in out.parts or 'target'in out.parts:p.error('--out must be NEW persistent results/')
 for n,h in SOURCES.items():assert sha(a.reference/n)==h,n
 core=(a.reference/'AsahiLinux-i2c-pasemi-core.c').read_text();platform=(a.reference/'AsahiLinux-i2c-pasemi-platform.c').read_text();defines=[]
 for name in['REG_CTL','REG_REV','REG_IMASK','CTL_MTR','CTL_MRR','CTL_UJM','CTL_CLK_M','CTL_EN']:
  got=re.findall(r'^#define\s+'+name+r'\s+[^\n]+',core,re.M);assert len(got)==1,name;defines+=got
 sentinel=re.findall(r'^#define\s+PASEMI_HW_REV_PCI\s+[^\n]+',(a.reference/'AsahiLinux-i2c-pasemi-core.h').read_text(),re.M);assert len(sentinel)==1
 selected='\n'.join(defines+sentinel+[block(core,'static void pasemi_reset('),block(platform,'static int\npasemi_platform_i2c_calc_clk_div('),block(core,'int pasemi_i2c_common_probe(')])+'\n'
 work.mkdir(parents=True);out.mkdir(parents=True);(work/'selected.h').write_text(selected);here=Path(__file__).resolve().parent
 ccmd=['cc','-std=c11','-O2','-Wall','-Wextra','-Werror','-I',str(work),str(here/'fixture.c'),'-o',str(work/'c-check')]
 with(out/'compile.log').open('w')as log:result=subprocess.run(ccmd,stdout=log,stderr=subprocess.STDOUT)
 assert result.returncode==0;c=subprocess.check_output([str(work/'c-check')]);(out/'c-ledger.log').write_bytes(c)
 rcmd=['cargo','run','--offline','--locked','--manifest-path',str(here/'Cargo.toml'),'--target-dir',str(work/'cargo')]
 with(out/'rust-build.log').open('w')as log:result=subprocess.run(rcmd,stdout=subprocess.PIPE,stderr=log)
 assert result.returncode==0;(out/'rust-ledger.log').write_bytes(result.stdout);assert result.stdout==c
 (out/'result.json').write_text(json.dumps({'scope':'Pinned Linux common_probe/reset/divider actual functions over RAM compared with production Engine. Adapter registration stub asserts both stores precede children. No codec, SMSTA write, PMGR/pin hardware, clocks, DMA or physical silence proof.','sources':SOURCES,'selected_sha256':sha(work/'selected.h'),'fixture_sha256':sha(here/'fixture.c'),'commands':[ccmd,rcmd],'write_ledger_exact':True,'controller_stores':4,'passed':True},indent=2)+'\n');print('PASS actual Linux probe/reset/divider and four production fixed stores')
if __name__=='__main__':main()
