#!/usr/bin/env python3
"""Execute pinned Linux and matching R11 C MMIO accessors, never MMIO itself.

Compares every GMU/RSCC/PDC register used by Dross, dynamic sequence/firmware
extents, and the shared Rust translation against actual stock FDT resources.
Only readl/writel/memcpy_toio are replaced by address recorders.
"""
import argparse, base64, hashlib, json, re, subprocess, sys
from pathlib import Path
from urllib.request import urlopen
import xml.etree.ElementTree as E
ROOT=Path(__file__).resolve().parents[3];PACKAGE=Path(__file__).resolve().parents[1]
p=argparse.ArgumentParser(description=__doc__);p.add_argument('--out',type=Path,required=True);p.add_argument('--dtb',type=Path,required=True);a=p.parse_args();out=a.out.resolve();out.mkdir(parents=True,exist_ok=True)
ref=out/'reference';ref.mkdir(exist_ok=True)
def source(manifest,needed,prefix):
 result={}
 for item in json.loads((PACKAGE/manifest).read_text()):
  name=item['url'].split('?')[0].rsplit('/',1)[1]
  if name not in needed:continue
  f=ref/(prefix+name)
  if not f.exists():
   b=urlopen(item['url']).read();f.write_bytes(base64.b64decode(b) if '?format=TEXT' in item['url'] else b)
  b=f.read_bytes();assert len(b)==item['bytes'] and hashlib.sha256(b).hexdigest()==item['sha256'],name
  result[name]=b.decode()
 assert set(result)==set(needed),set(needed)-set(result)
 return result
linux=source('UPSTREAM.json',{'a6xx_gmu.c','a6xx_gmu.h','a6xx.xml','a6xx_gmu.xml','sdm845.dtsi'},'linux-')
r11=source('R11-UPSTREAM.json',{'kgsl_gmu.c','adreno.c','adreno_a6xx.c','a6xx_reg.h'},'r11-')
def function(text,name):
 m=re.search(r'^(?:static\s+)?(?:inline\s+)?(?:u32|void)\s*\n?'+name+r'\([^;]*?\n\{',text,re.M|re.S);assert m,name
 end=m.end();depth=1
 while depth:depth+=(text[end]=='{')-(text[end]=='}');end+=1
 return text[m.start():end]
# Actual stock addresses and actual mainline split windows must agree.
sys.path.insert(0,str(ROOT/'dross/phone'));import fdt
stock=fdt.parse(a.dtb.read_bytes())
def nodes(n):
 yield n
 for c in n.children:yield from nodes(c)
gmu=next(n for n in nodes(stock.root) if n.props.get('reg-names',b'').split(b'\0')[0]==b'kgsl_gmu_reg')
gpu=next(n for n in nodes(stock.root) if n.props.get('reg-names',b'').split(b'\0')[0]==b'kgsl_3d0_reg_memory')
gmub,gmusz,pdcb,pdcsz=gmu.cells('reg');gpub,gpusz=gpu.cells('reg')[:2]
assert (gpub,gpusz,gmub,gmusz,pdcb,pdcsz)==(0x5000000,0x40000,0x506a000,0x30000,0xb200000,0x300000)
block=re.search(r'gmu: gmu@506a000 \{(.*?)\n\t\t\};',linux['sdm845.dtsi'],re.S).group(1)
resources=re.search(r'reg = (.*?);',block,re.S).group(1)
cells=[int(x,0) for x in re.findall(r'0x[0-9a-fA-F]+|\b\d+\b',resources)]
assert cells==[0,gmub,0,gmusz,0,0xb280000,0,0x10000,0,0xb480000,0,0x10000]
rscc_assignment=re.search(r'gmu->rscc = gmu->mmio \+ 0x23000;',linux['a6xx_gmu.c']).group()
delta_assignment=re.search(r'gmu->gmu2gpu_offset = \(gmu->reg_phys - device->reg_phys\) >> 2;',r11['kgsl_gmu.c']).group()
values={}
for name in ['a6xx.xml','a6xx_gmu.xml']:
 for domain in E.fromstring(linux[name]).findall('{*}domain'):
  prefix=domain.attrib['name'].removeprefix('A6XX').lstrip('_')
  for reg in list(domain):
   if reg.tag.split('}')[-1] not in ['reg32','reg64','array']:continue
   key=(prefix+'_' if prefix else '')+reg.attrib['name'];values[key]=int(reg.attrib['offset'],0)
   if reg.tag.split('}')[-1]=='array':values[key+'_BASE']=values[key]
macros={n:int(v,16) for n,v in re.findall(r'#define\s+(\w+)\s+(0x[0-9a-fA-F]+)',r11['a6xx_reg.h'])}
cases=[]
for file in ['regs.rs','core_regs.rs']:
 for name,value in re.findall(r'pub const ([A-Z0-9_]+):\s*u32\s*=\s*(0x[0-9a-f]+);',(PACKAGE/'src'/file).read_text()):
  word=int(value,0);assert values[name]==word,name
  if file=='core_regs.rs' and not (name.startswith('GMU_') or name.startswith('GPU_GMU_')):continue
  space='PdcSequence' if name=='PDC_GPU_SEQ_MEM_0' else 'Pdc' if name.startswith('PDC_') else 'Rscc' if name.startswith(('RSCC_','GPU_RSCC_')) else 'Gmu'
  oemname=name if name.startswith('PDC_') else 'A6XX_'+name
  cases.append((name,space,word,macros.get(oemname)))
# Expanded accesses include all fixed loops used by the real driver, not just
# base constants. Firmware is exactly the legacy flat32KiB image copied by Linux.
for name,space,word,oem in cases[:]:
 extra=range(1,8192) if name=='GMU_CM3_ITCM_START' else [0xff8] if name=='GMU_CM3_DTCM_START' else [2,4] if name.startswith('RSCC_HIDDEN_TCS_CMD0_') else range(1,5) if name in ['RSCC_SEQ_MEM_0_DRV0','PDC_GPU_SEQ_MEM_0'] else [4,8] if re.match(r'PDC_GPU_TCS[13]_CMD0_',name) else []
 for n in extra:cases.append((name+'+'+str(n),space,word+n,None if oem is None else oem+n))
code='''#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
typedef uint32_t u32;
#define __iomem
#define wmb() ((void)0)
#define rmb() ((void)0)
#define trace_kgsl_regwrite(...) ((void)0)
static uintptr_t captured; static unsigned copied;
static u32 readl(void *p){captured=(uintptr_t)p;return 0;}
static void writel(u32 v,void *p){captured=(uintptr_t)p;}
#define __raw_readl readl
#define __raw_writel writel
static void memcpy_toio(void *p,const void *s,unsigned n){captured=(uintptr_t)p;copied=n;}
struct a6xx_gmu{void *mmio,*rscc;};
struct gmu_device{void *reg_virt;uintptr_t reg_phys;unsigned gmu2gpu_offset;};
struct kgsl_device{struct gmu_device gmu;uintptr_t reg_phys;};
'''
for name in ['gmu_read','gmu_write','gmu_write_bulk','gmu_read_rscc','gmu_write_rscc']:code+=function(linux['a6xx_gmu.h'],name)+'\n'
code+=function(linux['a6xx_gmu.c'],'pdc_write')+'\n'
for name in ['adreno_gmu_regread','adreno_gmu_regwrite']:code+=function(r11['adreno.c'],name)+'\n'
code+=function(r11['adreno_a6xx.c'],'_regwrite')+'\n'
code+='int main(void){struct a6xx_gmu l={.mmio=(void*)'+hex(gmub)+'}; struct a6xx_gmu *gmu=&l;'+rscc_assignment+'\n'
code+='struct kgsl_device dev={.reg_phys='+hex(gpub)+',.gmu={.reg_virt=(void*)'+hex(gmub)+',.reg_phys='+hex(gmub)+'}}; {struct kgsl_device *device=&dev;struct gmu_device *gmu=&device->gmu;'+delta_assignment+'}\n'
for i,(name,space,word,oem) in enumerate(cases):
 base=0xb280000 if space=='Pdc' else 0xb480000
 call=(f'gmu_read_rscc(&l,{word});' if space=='Rscc' else f'pdc_write((void*){base},{word},0);' if space.startswith('Pdc') else f'gmu_read(&l,{word});')
 write=(f'gmu_write_rscc(&l,{word},0);' if space=='Rscc' else call if space.startswith('Pdc') else f'gmu_write(&l,{word},0);')
 code+=call+'uintptr_t a'+str(i)+'=captured;'+write+f'if(captured!=a{i})abort();'
 if oem is not None:
  code+=(f'_regwrite((void*){pdcb},{oem},0);' if space.startswith('Pdc') else f'adreno_gmu_regwrite(&dev,{oem},0);')
  code+=f'if(captured!=a{i})abort();'
  if not space.startswith('Pdc'):code+=f'u32 v{i};adreno_gmu_regread(&dev,{oem},&v{i});if(captured!=a{i})abort();'
 code+=f'printf("{name} %lx\\n",(unsigned long)captured);\n'
code+='gmu_write_bulk(&l,0xc00,0,32768);if(captured!=0x506d000||copied!=32768)abort();return 0;}\n'
(out/'source-addresses.c').write_text(code)
subprocess.run(['cc','-std=gnu11',str(out/'source-addresses.c'),'-o',str(out/'source-addresses')],check=True)
expected=subprocess.check_output([str(out/'source-addresses')],text=True)
helper=ROOT/'dross/user/qcom-platform/src/adreno_addresses.rs'
rust=f'#[path="{helper}"]mod address;use address::Space;fn main(){{\n'
for name,space,word,_ in cases:
 rust+=f'let p=address::physical(Space::{space},{word}).unwrap();println!("{name} {{p:x}}");'
 if name=='GPU_CC_GX_GDSCR':rust+=f'assert_eq!(address::user_offset(Space::{space},{word}),None);'
 else:rust+=f'assert!(address::user_offset(Space::{space},{word}).is_some());'
# Exact end and overflow tests enforce the actual truncated grant boundary.
rust+='''assert_eq!(address::CM3_SYSRESET,0x507e000);
assert_eq!(address::user_offset(Space::Gmu,0x97ff),Some(0x25ffc));
assert_eq!(address::user_offset(Space::Gmu,0x9800),None);
assert_eq!(address::user_offset(Space::Rscc,0xbff),Some(0x25ffc));
assert_eq!(address::user_offset(Space::Rscc,0xc00),None);
for s in [Space::Gpu,Space::Gmu,Space::Rscc,Space::Pdc,Space::PdcSequence]{assert_eq!(address::physical(s,u32::MAX),None);}
}'''
(out/'rust-addresses.rs').write_text(rust)
subprocess.run(['rustc','--edition=2024',str(out/'rust-addresses.rs'),'-o',str(out/'rust-addresses')],check=True)
actual=subprocess.check_output([str(out/'rust-addresses')],text=True)
assert actual==expected,'C/Rust address mismatch'
(out/'addresses.txt').write_text(actual)
result={'passed':True,'cases':len(cases),'r11_named_cases':sum(o is not None for _,_,_,o in cases),'linux_only_register_names':[n for n,_,_,o in cases if o is None],'stock_dtb_sha256':hashlib.sha256(a.dtb.read_bytes()).hexdigest(),'cm3_sysreset':'0x507e000','rscc_base':'0x508d000','gmu_user_bytes':'0x26000','firmware_range':['0x506d000','0x5075000'],'gpucc_access':'kernel lease only, excluded from user GMU window','hardware_test':False,'source_accessors':['Linux gmu_read/write/bulk, gmu_read/write_rscc, pdc_write','R11 adreno_gmu_regread/write, _regwrite, gmu2gpu_offset assignment']}
print(json.dumps(result,indent=2));(out/'result.json').write_text(json.dumps(result,indent=2)+'\n')
