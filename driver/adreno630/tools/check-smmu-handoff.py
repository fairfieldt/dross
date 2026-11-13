#!/usr/bin/env python3
"""Compile pinned Linux/R11 CBAR blocks unchanged; no device operations."""
import argparse, hashlib, json, pathlib, re, subprocess
p = argparse.ArgumentParser()
p.add_argument('--references', type=pathlib.Path, required=True)
p.add_argument('--out', type=pathlib.Path, required=True)
a = p.parse_args(); a.out.mkdir(parents=True, exist_ok=True)
pins = {
 'r11-arm-smmu.c': 'd09aba944c5d00f34f51d76b96a4338be0639542ab030e4551ca2f4b64cf2c23',
 'linux-arm-smmu.c': 'd5a22b62915e52d2f01744fc68507a8bdf626b68fe090bef6a66a633ecb4fb4a',
 'linux-arm-smmu.h': 'ed85998794695d1a824dc1b86f680c8d124546688fd2665e00e3cbcfa9546b53',
}
sources = {}
for name, digest in pins.items():
 b = (a.references/name).read_bytes()
 if hashlib.sha256(b).hexdigest() != digest: raise RuntimeError('pin mismatch: '+name)
 sources[name] = b.decode()
def macro(text, name):
 m = re.search(r'^#define[ \t]+'+re.escape(name)+r'(?:\([^\n]*?\))?[ \t]+[^\n]+$', text, re.M)
 if not m: raise RuntimeError('missing actual-source macro '+name)
 if m.group().endswith('\\'): raise RuntimeError('unexpected multiline macro')
 return m.group()
common = '''#include <assert.h>
#include <stdint.h>
#include <stdbool.h>
#include <stdio.h>
#define BIT(n) (1U<<(n))
#define GENMASK(h,l) ((uint32_t)(~0U << (l)) & (uint32_t)(~0U >> (31-(h))))
#define FIELD_PREP(mask,value) (((uint32_t)(value)<<__builtin_ctz(mask)) & (mask))
#define ARM_SMMU_V2 2
#define ARM_SMMU_FEAT_VMID16 (1U<<6)
typedef uint32_t u32;
typedef uint16_t u16;
struct config {u32 cbar,irptndx,cbndx,vmid;};
struct device {u32 version,features,cavium_id_base;};
static u32 emitted;
'''
results=[]
for variant in ['r11', 'linux']:
 src=sources[variant+'-arm-smmu.c']
 start=src.index('/* CBAR */',src.index('void arm_smmu_write_context_bank('))
 end=src.index('\n\t/*\n\t * T',start)
 block=src[start:end]
 if variant=='r11':
  names=['CBAR_IRPTNDX_SHIFT','CBAR_S1_BPSHCFG_NSH','CBAR_S1_BPSHCFG_SHIFT',
   'CBAR_S1_MEMATTR_WB','CBAR_S1_MEMATTR_SHIFT','CBAR_VMID_SHIFT','ARM_SMMU_CB_VMID','ARM_SMMU_GR1_CBAR',
   'ARM_SMMU_CB_S1_TLBIALL','ARM_SMMU_CB_TLBSYNC','ARM_SMMU_CB_TLBSTATUS']
  definitions='\n'.join(macro(src,n) for n in names)
  adapter='#define writel_relaxed(value,address) do{assert((address)==4U*idx);emitted=(value);}while(0)\n'
  cfg_cbar='1U<<16'
 else:
  hdr=sources['linux-arm-smmu.h']
  names=['ARM_SMMU_CBAR_TYPE','ARM_SMMU_CBAR_IRPTNDX','ARM_SMMU_CBAR_S1_BPSHCFG',
   'ARM_SMMU_CBAR_S1_BPSHCFG_NSH','ARM_SMMU_CBAR_S1_MEMATTR','ARM_SMMU_CBAR_S1_MEMATTR_WB',
   'ARM_SMMU_CBAR_VMID','ARM_SMMU_GR1_CBAR','ARM_SMMU_CB_TLBSYNC','ARM_SMMU_CB_TLBSTATUS']
  definitions='\n'.join(macro(hdr,n) for n in names)
  adapter='#define arm_smmu_gr1_write(device,address,value) do{assert((address)==4U*idx);emitted=(value);}while(0)\n'
  cfg_cbar='1'
 main='''
static u32 run(u32 idx,u32 vmid){
 struct device dev={.version=ARM_SMMU_V2,.features=0,.cavium_id_base=0};
 struct config config={.cbar=CBARVALUE,.irptndx=7,.cbndx=idx,.vmid=vmid};
 struct device *smmu=&dev; struct config *cfg=&config;
 u32 reg; bool stage1=true; uintptr_t gr1_base=0;
 BLOCK
 (void)gr1_base; return emitted;
}
int main(void){
 for(u32 bank=1;bank<=44;bank+=43) for(u32 vmid=0;vmid<256;vmid++) assert(run(bank,vmid)==0x1f300);
 assert(ARM_SMMU_CB_TLBSYNC==0x7f0 && ARM_SMMU_CB_TLBSTATUS==0x7f4);
 TLBIASSERT
 printf("CBAR=%08x SYNC=%03x STATUS=%03x\\n",run(1,0),ARM_SMMU_CB_TLBSYNC,ARM_SMMU_CB_TLBSTATUS);
}
'''.replace('CBARVALUE',cfg_cbar).replace('BLOCK',block).replace('TLBIASSERT',
 'assert(ARM_SMMU_CB_S1_TLBIALL==0x618);' if variant=='r11' else '')
 code=common+definitions+'\n'+adapter+main
 c=a.out/(variant+'-cbar.c'); exe=a.out/(variant+'-cbar')
 c.write_text(code)
 subprocess.run(['cc','-std=c11','-Wall','-Wextra','-Werror',str(c),'-o',str(exe)],check=True)
 result=subprocess.check_output([str(exe)],text=True).strip()
 results.append({'source':variant,'actual_cbar_block_sha256':hashlib.sha256(block.encode()).hexdigest(),
  'CBAR_cases':512,'result':result,'scope':'actual pinned C CBAR block/macro semantics only; no physical or namespace cleanliness claim'})
print(json.dumps({'source_pins':pins,'results':results},indent=2))
