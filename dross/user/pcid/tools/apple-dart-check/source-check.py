#!/usr/bin/env python3
"""Compare production geometry/read plans with pinned primary C macros."""
import argparse, hashlib, json, re, subprocess
from pathlib import Path
PINS={'dart':'7e5a1267c7866c9f064fb83a91189b30f78bf9213c8b329246ad549317b491d6',
      'pcie':'215a0d4d7042bab30b769f2877d3905582d25fc9991e56382a510f3eb134453c'}
def sha(p):return hashlib.sha256(p.read_bytes()).hexdigest()
def main():
 p=argparse.ArgumentParser(description=__doc__)
 for name in ['dart','pcie','work','out']:p.add_argument('--'+name,type=Path,required=True)
 a=p.parse_args();assert not a.work.exists() and not a.out.exists();a.work.mkdir(parents=True);a.out.mkdir(parents=True)
 sources={name:getattr(a,name).read_text()for name in PINS}
 for name,digest in PINS.items():assert sha(getattr(a,name))==digest
 dart_names=['DART_PARAMS1_PAGE_SHIFT','DART_T8110_PARAMS3_PA_WIDTH','DART_T8110_PARAMS3_VA_WIDTH','DART_T8110_PARAMS4_NUM_SIDS','DART_T8110_PARAMS4_NUM_CLIENTS','DART_T8110_PARAMS2_READ_PORTS','DART_T8110_PARAMS2_WRITE_PORTS','DART_T8110_PROTECT','DART_T8110_PROTECT_LOCK','DART_T8110_TLB_CMD','DART_T8110_ERROR_ADDR_LO','DART_T8110_ERROR_ADDR_HI','DART_T8110_ERROR_MASK','DART_T8110_ERROR','DART_T8110_ENABLE_STREAMS','DART_T8110_TCR','DART_T8110_TTBR','DART_T8110_OUTSTANDING']
 pcie_names=['PORT_INTSTAT','PORT_INTMSK','PORT_MSICFG','PORT_MSIBASE','PORT_MSIADDR','PORT_RID2SID','PORT_OUTS_NPREQS','PORT_RXWR_FIFO','PORT_RXRD_FIFO','PORT_OUTS_CPLS','PORT_OUTS_PREQS_HDR','PORT_OUTS_PREQS_DATA']
 defines=[]
 for name,origin in [(n,'dart')for n in dart_names]+[(n,'pcie')for n in pcie_names]:
  found=re.findall(r'^#define\s+'+re.escape(name)+r'(?:\([^\n]*?\))?\s+[^\n]+',sources[origin],re.M);assert len(found)==1,(name,found);defines.append(found[0])
 hw=sources['dart'].split('static const struct apple_dart_hw apple_dart_hw_t8110 = {',1)[1].split('};',1)[0]
 assert '.max_sid_count = 256' in hw and '.ttbr_count = 1' in hw and '.type = DART_T8110' in hw
 c=r'''
#include <stdint.h>
#include <inttypes.h>
#include <stdio.h>
#define BIT(n) (UINT32_C(1)<<(n))
#define GENMASK(h,l) ((UINT32_MAX>>(31-(h)))&(UINT32_MAX<<(l)))
#define FIELD_GET(m,v) (((v)&(m))>>__builtin_ctz(m))
DEFINES
static void emit(unsigned a,unsigned o){printf("R %u %x\n",a,o);}
int main(void){uint32_t p[4];while(scanf("%"SCNx32" %"SCNx32" %"SCNx32" %"SCNx32,p,p+1,p+2,p+3)==4){
 unsigned page=FIELD_GET(DART_PARAMS1_PAGE_SHIFT,p[0]),version=p[2]&0xffff,pa=FIELD_GET(DART_T8110_PARAMS3_PA_WIDTH,p[2]),va=FIELD_GET(DART_T8110_PARAMS3_VA_WIDTH,p[2]),sids=FIELD_GET(DART_T8110_PARAMS4_NUM_SIDS,p[3]),clients=FIELD_GET(DART_T8110_PARAMS4_NUM_CLIENTS,p[3]);
 unsigned r=FIELD_GET(DART_T8110_PARAMS2_READ_PORTS,p[1]),w=FIELD_GET(DART_T8110_PARAMS2_WRITE_PORTS,p[1]),ports=r>w?r:w;
 if(page!=14||version>=0x202||!pa||!va||!sids||sids>256||p[0]==UINT32_MAX||p[1]==UINT32_MAX||p[2]==UINT32_MAX||p[3]==UINT32_MAX){puts("X");continue;}
 printf("G %u %u %u %u %u %u %u\n",page,version,pa,va,sids,clients,ports);
 for(unsigned i=0;i<4;i++)emit(0,4*i);
 unsigned global[]={DART_T8110_PROTECT,DART_T8110_PROTECT_LOCK,DART_T8110_TLB_CMD,DART_T8110_ERROR_ADDR_LO,DART_T8110_ERROR_ADDR_HI,DART_T8110_ERROR_MASK,DART_T8110_ERROR};
 for(unsigned i=0;i<sizeof(global)/sizeof(global[0]);i++)emit(0,global[i]);
 for(unsigned i=0;i<(sids+31)/32;i++)emit(0,DART_T8110_ENABLE_STREAMS+4*i);
 for(unsigned i=0;i<sids;i++)emit(0,DART_T8110_TCR+4*i);
 for(unsigned i=0;i<sids;i++)emit(0,DART_T8110_TTBR+4*i);
 if(ports&&ports<=4)for(unsigned i=0;i<ports;i++)emit(0,DART_T8110_OUTSTANDING(i));
 unsigned port[]={PORT_INTSTAT,PORT_INTMSK,PORT_MSICFG,PORT_MSIBASE,PORT_MSIADDR};for(unsigned i=0;i<sizeof(port)/sizeof(port[0]);i++)emit(1,port[i]);
 for(unsigned i=0;i<64;i++)emit(1,PORT_RID2SID+4*i);
 unsigned counters[]={PORT_OUTS_NPREQS,PORT_RXWR_FIFO,PORT_RXRD_FIFO,PORT_OUTS_CPLS,PORT_OUTS_PREQS_HDR,PORT_OUTS_PREQS_DATA};for(unsigned i=0;i<sizeof(counters)/sizeof(counters[0]);i++)emit(1,counters[i]);
 for(unsigned i=0;i<4;i++)emit(0,4*i);
 }return 0;}
'''.replace('DEFINES','\n'.join(defines))
 source=a.work/'fixture.c';source.write_text(c);binary=a.work/'fixture';compile=['cc','-std=c11','-O2','-Wall','-Wextra','-Werror',str(source),'-o',str(binary)];subprocess.run(compile,check=True)
 vectors=[]
 for page in [12,14,15]:
  for version in [0x100,0x201,0x202,0x204]:
   for sids in [0,1,31,32,33,255,256,257]:
    for ports in [0,2,4,5]:
     for pa,va in [(42,32),(0,32),(42,0)]:vectors.append([page<<24,ports<<16,(pa<<24)|(va<<16)|version,(8<<16)|sids])
 vectors.extend([[0xffffffff]*4,[14<<24,0xffffffff,(42<<24)|(32<<16)|0x200,256]])
 data=''.join(' '.join(f'{v:x}'for v in row)+'\n'for row in vectors).encode();(a.work/'vectors.txt').write_bytes(data)
 c_result=subprocess.run([str(binary)],input=data,capture_output=True,check=True)
 here=Path(__file__).resolve().parent;rust=['cargo','run','--offline','--locked','--manifest-path',str(here/'Cargo.toml'),'--bin','apple-dart-check','--target-dir',str(a.work/'cargo'),'--','--vectors']
 r_result=subprocess.run(rust,input=data,capture_output=True,check=True);(a.out/'build.log').write_bytes(r_result.stderr)
 (a.out/'c.txt').write_bytes(c_result.stdout);(a.out/'rust.txt').write_bytes(r_result.stdout);assert c_result.stdout==r_result.stdout
 result={'passed':True,'scope':'Source-macro geometry/read-plan differential only; no hardware or primary whole-driver execution. Native stop/MSI/DMA semantics remain unqualified.','pin':'fc0a069587a6588426d9d9a87b6ad45389ef629d','source_sha256':PINS,'vectors':len(vectors),'stdout_sha256':hashlib.sha256(c_result.stdout).hexdigest(),'generated_c_sha256':sha(source),'compile_command':compile,'rust_command':rust,'script_sha256':sha(Path(__file__))};(a.out/'result.json').write_text(json.dumps(result,indent=2)+'\n');print('PASS',len(vectors),'primary C/Rust macro geometry/read-plan cases')
if __name__=='__main__':main()
