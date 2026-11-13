#!/usr/bin/env python3
"""Compare kernel geometry with compiled pinned Linux expressions and captures."""
import argparse,hashlib,json,re,subprocess
from pathlib import Path
ROOT=Path(__file__).resolve().parents[3];PACKAGE=Path(__file__).resolve().parents[1]
p=argparse.ArgumentParser(description=__doc__);p.add_argument('--out',type=Path,required=True);p.add_argument('--reference',type=Path,required=True);a=p.parse_args();out=a.out.resolve();out.mkdir(parents=True,exist_ok=True);ref=a.reference.resolve()
for name in ['arm-smmu.c','arm-smmu.h']:
 item=next(r for r in json.loads((PACKAGE/'UPSTREAM.json').read_text())if r['url'].split('?')[0].rsplit('/',1)[-1]==name);b=(ref/name).read_bytes();assert len(b)==item['bytes']and hashlib.sha256(b).hexdigest()==item['sha256']
c=(ref/'arm-smmu.c').read_text();h=(ref/'arm-smmu.h').read_text()
page=re.search(r'smmu->pgshift = .*?;',c).group();size=re.search(r'size = 1 << \(FIELD_GET\(ARM_SMMU_ID1_NUMPAGENDXB, id\) \+ 1\);',c).group();total=re.search(r'if \(smmu->numpage != (.*?)\)',c).group(1);assign=re.search(r'smmu->numpage = size;',c).group()
macro='\n'.join(re.findall(r'^#define (?:ARM_SMMU_ID1_PAGESIZE|ARM_SMMU_ID1_NUMPAGENDXB|ARM_SMMU_ID0_NUMSIDB|ARM_SMMU_ID0_NUMSMRG|ARM_SMMU_ID1_NUMCB|ARM_SMMU_ID2_OAS|ARM_SMMU_CB\(s, n\)).*$',h,re.M))
pagefn=re.search(r'static inline void __iomem \*arm_smmu_page\(.*?\n\}',h,re.S).group();bitsfn=re.search(r'static int arm_smmu_id_size_to_bits\(.*?\n\}',c,re.S).group()
captures=[(0x48016605,0x20000005,0x7511,0x200626,0x10000),(0x4c017e4c,0x5000002d,0x5555,0x2b0406,0x80000)]
code='''#include <stdint.h>
#include <stdio.h>
#define BIT(n) (1U<<(n))
#define GENMASK(h,l) (((~0U)<<(l))&((~0U)>>(31-(h))))
#define FIELD_GET(mask,x) (((x)&(mask))>>__builtin_ctz(mask))
#define __iomem
struct arm_smmu_device{unsigned pgshift,numpage;void *base;};
'''+macro+'\n'+pagefn+'\n'+bitsfn+'\nint main(void){\n'
for f in range(8):
 code+='{unsigned id='+str(f<<28)+',size;struct arm_smmu_device s={0};struct arm_smmu_device *smmu=&s;'+page+size+'unsigned total='+total+';'+assign+f'printf("SIZE {f} %x %lx\\n",total,(unsigned long)arm_smmu_page(smmu,ARM_SMMU_CB(smmu,0)));}}\n'
for index,(id0,id1,id2,_,_)in enumerate(captures):
 code+='{unsigned id='+str(id1)+',size;struct arm_smmu_device s={0};struct arm_smmu_device *smmu=&s;'+page+size+'unsigned total='+total+';'+assign+f'printf("CAP {index} %x %lx %x %x %x %x\\n",total,(unsigned long)arm_smmu_page(smmu,ARM_SMMU_CB(smmu,0)),FIELD_GET(ARM_SMMU_ID1_NUMCB,id),FIELD_GET(ARM_SMMU_ID0_NUMSMRG,{id0}),(1U<<FIELD_GET(ARM_SMMU_ID0_NUMSIDB,{id0}))-1,arm_smmu_id_size_to_bits(FIELD_GET(ARM_SMMU_ID2_OAS,{id2})));}}\n'
code+='return 0;}';(out/'geometry-source.c').write_text(code);subprocess.run(['cc','-std=gnu11',str(out/'geometry-source.c'),'-o',str(out/'geometry-source')],check=True);expected=subprocess.check_output([str(out/'geometry-source')],text=True);(out/'source.txt').write_text(expected)
model=ROOT/'dross/kernel/src/platform/aarch64/smmu_model.rs';rust=f'#[allow(dead_code)]#[path="{model}"]mod model;fn main(){{\n'
for line in expected.splitlines():
 tag,n,*values=line.split();values=[int(x,16)for x in values]
 if tag=='SIZE':
  total,cb=values;ident=int(n)<<28|5
  if total in [0x10000,0x80000]:rust+=f'let g=model::Geometry::decode(0x48016605,{ident},0x7511,0x200626,{total}).unwrap();assert_eq!(g.context_offset,{cb});\n'
  else:rust+=f'assert!(model::Geometry::decode(0x48016605,{ident},0x7511,0x200626,{total}).is_none());\n'
 else:
  id0,id1,id2,control,resource=captures[int(n)];total,cb,contexts,groups,sidmask,bits=values;assert total==resource
  rust+=f'let g=model::Geometry::decode({id0},{id1},{id2},{control},{resource}).unwrap();assert_eq!((g.context_offset,g.contexts,g.groups,g.sid_mask,g.physical_bits),({cb},{contexts},{groups},{sidmask},{bits}));\n'
rust+='println!("PASS:8 compiled-C ID1 geometries and both actual SDM845 captures");}';(out/'geometry-rust.rs').write_text(rust);subprocess.run(['rustc','--edition=2024',str(out/'geometry-rust.rs'),'-o',str(out/'geometry-rust')],check=True);print(subprocess.check_output([str(out/'geometry-rust')],text=True));print(expected)
