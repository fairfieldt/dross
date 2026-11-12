#!/usr/bin/env python3
"""Compare Rust A630 wire output to compiled, hash-pinned Linux source."""
import argparse
import base64
import hashlib
import json
from pathlib import Path
import re
import subprocess
from urllib.request import urlopen

ROOT=Path(__file__).resolve().parents[3]
PACKAGE=Path(__file__).resolve().parents[1]
p=argparse.ArgumentParser(description=__doc__)
p.add_argument('--target',type=Path,required=True,help='Task-owned disposable output directory')
a=p.parse_args();out=a.target.resolve();out.mkdir(parents=True,exist_ok=True)
cache=out/'reference';cache.mkdir(exist_ok=True)
refs=json.loads((PACKAGE/'UPSTREAM.json').read_text())
needed={'adreno_gpu.h','a6xx_hfi.h','a6xx_hfi.c','a6xx.xml','a6xx_gmu.xml','a6xx_catalog.c','a6xx_gpu.h','a6xx_gpu.c','adreno_pm4.xml'}
for r in refs:
    name=r['url'].split('?')[0].rsplit('/',1)[1]
    if name not in needed:continue
    f=cache/name
    if not f.exists():
        raw=urlopen(r['url']).read()
        f.write_bytes(base64.b64decode(raw) if '?format=TEXT' in r['url'] else raw)
    if hashlib.sha256(f.read_bytes()).hexdigest()!=r['sha256']:
        raise RuntimeError('reference hash mismatch: '+str(f))

header=(cache/'adreno_gpu.h').read_text()
parity=re.search(r'static inline u32 PM4_PARITY\(u32 val\)\n\{.*?\n\}',header,re.S).group()
packet=re.search(r'OUT_RING\(ring, (CP_TYPE7_PKT.*?);',header,re.S).group(1)[:-1]
struct=re.search(r'struct a6xx_hfi_msg_bw_table \{.*?\n\};',(cache/'a6xx_hfi.h').read_text(),re.S).group()
function=re.search(r'static void a6xx_build_bw_table\(.*?\n\}',(cache/'a6xx_hfi.c').read_text(),re.S).group()
ib=re.search(r'OUT_PKT7\(ring, CP_INDIRECT_BUFFER_PFE, 3\);.*?OUT_RING\(ring, submit->cmd\[i\]\.size\);',(cache/'a6xx_gpu.c').read_text(),re.S).group()
import xml.etree.ElementTree as E
pm4=E.fromstring((cache/'adreno_pm4.xml').read_bytes())
opcode=next(int(v.attrib['value'],0)for v in pm4.findall('.//{*}value')if v.attrib.get('name')=='CP_INDIRECT_BUFFER_PFE')
c='''#include <stdint.h>
#include <stdio.h>
typedef uint32_t u32;
#define CP_TYPE7_PKT 0x70000000
'''+parity+'\n'+struct+'\n'+function+'''
static void pkt(unsigned opcode,unsigned cnt){printf(" %08x",'''+packet+''');}
#define OUT_PKT7(ring,op,count) pkt(op,count)
#define OUT_RING(ring,value) printf(" %08x",(u32)(value))
#define lower_32_bits(value) ((u32)(value))
#define upper_32_bits(value) ((u32)((value)>>32))
#define CP_INDIRECT_BUFFER_PFE '''+str(opcode)+'''
int main(void){
struct a6xx_hfi_msg_bw_table msg={0};a6xx_build_bw_table(&msg);
u32 *words=(u32*)&msg;printf("BW");for(unsigned n=0;n<sizeof(msg)/4;n++)printf(" %08x",words[n]);puts("");
unsigned counts[]={1,2,3,7,16,31,64,127,128,255,256,511,512,1013,1024,16381};
for(unsigned n=0;n<sizeof(counts)/sizeof(counts[0]);n++){
uint8_t opcode=0x3d;uint16_t cnt=counts[n]+2;u32 header='''+packet+''';
printf("PM4 %u %08x\\n",counts[n],header);}
struct {struct {uint64_t iova;u32 size;}cmd[2];}storage={{{0x112345ff8ull,2},{0x2000000,0xfffff}}},*submit=&storage;
for(unsigned i=0;i<2;i++){printf("IB");'''+ib+''';puts("");}
return 0;}
'''
(out/'source-fixture.c').write_text(c)
subprocess.run(['cc','-std=c11','-O2',str(out/'source-fixture.c'),'-o',str(out/'source-fixture')],check=True)
expected=subprocess.check_output([str(out/'source-fixture')],text=True)
actual=subprocess.check_output(['cargo','run','--quiet','--locked','--manifest-path',str(PACKAGE/'Cargo.toml'),
    '--target-dir',str(out/'cargo'),'--example','source-vectors'],cwd=ROOT,text=True)
(out/'source-c.txt').write_text(expected);(out/'source-rust.txt').write_text(actual)
assert actual==expected,'Rust wire output differs from compiled upstream C'
# Check every used word offset against the pinned XML, including GMU-local RSC
# and the separately mapped PDC/PDC-sequencer domains.
values={}
for name in ['a6xx.xml','a6xx_gmu.xml']:
    tree=E.fromstring((cache/name).read_bytes())
    for domain in tree.findall('{*}domain'):
        prefix=domain.attrib['name'].removeprefix('A6XX').lstrip('_')
        for reg in list(domain):
            if reg.tag.split('}')[-1] not in ['reg32','reg64','array']:continue
            key=(prefix+'_' if prefix else '')+reg.attrib['name']
            values[key]=int(reg.attrib['offset'],0)
            if reg.tag.split('}')[-1]=='array':values[key+'_BASE']=values[key]
for name,value in re.findall(r'pub const ([A-Z0-9_]+): u32 = (0x[0-9a-f]+);',(PACKAGE/'src/regs.rs').read_text()):
    assert values[name]==int(value,0),name
for name,value in re.findall(r'pub const ([A-Z0-9_]+):\s*u32\s*=\s*(0x[0-9a-f]+);',(PACKAGE/'src/core_regs.rs').read_text()):
    assert values[name]==int(value,0),name
catalog=(cache/'a6xx_catalog.c').read_text()
hwcg=re.search(r'static const struct adreno_reglist a630_hwcg\[\] = \{(.*?)\n\};',catalog,re.S).group(1)
expected_hwcg=[(values[name.removeprefix('REG_A6XX_')],int(value,0)) for name,value in re.findall(r'\{(REG_A6XX_\w+), (0x[0-9a-f]+)\}',hwcg)]
rust=(PACKAGE/'src/catalog.rs').read_text()
actual_hwcg=[tuple(int(n,0)for n in pair)for pair in re.findall(r'\((0x[0-9a-f]+),\s*(0x[0-9a-f]+)\)',rust)]
assert expected_hwcg==actual_hwcg,'A630 hardware clock gate catalog differs'
protect=re.search(r'static const u32 a630_protect_regs\[\] = \{.*?\n\};',catalog,re.S).group()
h=(cache/'a6xx_gpu.h').read_text()
macro_lines=[]
lines=h.splitlines();i=0
while i<len(lines):
    if lines[i].startswith('#define A6XX_PROTECT_'):
        while True:
            macro_lines.append(lines[i]);continued=lines[i].endswith('\\');i+=1
            if not continued:break
    else:i+=1
macros='\n'.join(macro_lines)
c='#include <stdio.h>\n#include <stdint.h>\ntypedef uint32_t u32;\n'+macros+'\n'+protect+'\nint main(void){for(unsigned i=0;i<sizeof(a630_protect_regs)/4;i++)printf("%08x\\n",a630_protect_regs[i]);return 0;}\n'
(out/'protect-source.c').write_text(c)
subprocess.run(['cc','-std=c11',str(out/'protect-source.c'),'-o',str(out/'protect-source')],check=True)
expected_protect=[int(x,16)for x in subprocess.check_output([str(out/'protect-source')],text=True).split()]
actual_protect=[int(x,0)for x in re.findall(r'0x[0-9a-f]+',rust.split('pub const PROTECT:')[1])]
assert actual_protect==expected_protect,'A630 protected register catalog differs'
print('PASS: A630 HWCG/protection catalogs and all GPU core register offsets match pinned source')
print('PASS: complete160-word bandwidth table,16 PM4 headers,2 actual a6xx_submit IB envelopes and all used register offsets match pinned Linux source')
