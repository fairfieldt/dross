#!/usr/bin/env python3
"""Compare the entire HFI queue image and real serializers to pinned C sources.

Linux queue/message constructors execute on ordinary host memory. Their send
backend records bytes only; it never models firmware completion or device I/O.
R11 struct layouts/bitfields independently qualify the shared legacy schema.
"""
import argparse,hashlib,json,re,subprocess
from pathlib import Path
ROOT=Path(__file__).resolve().parents[3];PKG=Path(__file__).resolve().parents[1]
p=argparse.ArgumentParser(description=__doc__);p.add_argument('--reference',type=Path,required=True);p.add_argument('--out',type=Path,required=True);a=p.parse_args();out=a.out.resolve();out.mkdir(parents=True,exist_ok=True);ref=a.reference.resolve()
for manifest,prefix,names in [('UPSTREAM.json','linux-',['a6xx_hfi.c','a6xx_hfi.h']),('R11-UPSTREAM.json','r11-',['kgsl_hfi.h','kgsl_hfi.c'])]:
 records=json.loads((PKG/manifest).read_text())
 for name in names:
  r=next(r for r in records if r['url'].split('?')[0].rsplit('/',1)[-1]==name);b=(ref/(prefix+name)).read_bytes();assert len(b)==r['bytes']and hashlib.sha256(b).hexdigest()==r['sha256']
h=(ref/'linux-a6xx_hfi.h').read_text();c=(ref/'linux-a6xx_hfi.c').read_text();r11=(ref/'r11-kgsl_hfi.h').read_text();r11c=(ref/'r11-kgsl_hfi.c').read_text()
def structure(text,name):return re.search(r'struct '+name+r'\s*\{.*?\n\};',text,re.S).group()
def function(text,name):
 m=re.search(r'^(?:static\s+)?(?:int|void)\s+'+name+r'\([^;]*?\n\{',text,re.M|re.S);assert m,name
 end=m.end();depth=1
 while depth:depth+=(text[end]=='{')-(text[end]=='}');end+=1
 return text[m.start():end]
code='''#include <stdint.h>
#include <stdbool.h>
#include <string.h>
#include <stdio.h>
#include <stddef.h>
#include <assert.h>
typedef uint32_t u32;typedef uint64_t u64;typedef int32_t s32;typedef uint8_t u8;
typedef int spinlock_t;typedef int atomic_t;
#define SZ_4K 4096
#define ARRAY_SIZE(x) (sizeof(x)/sizeof((x)[0]))
#define spin_lock_init(p) (*(p)=0)
#define atomic_set(p,v) (*(p)=(v))
#define MAX_RSP_PAYLOAD_SIZE 16
#define MAX_GX_LEVELS 16
#define MAX_CX_LEVELS 4
#define MAX_CNOC_LEVELS 2
#define MAX_CNOC_CMDS 6
#define MAX_BW_CMDS 8
'''
code+='\n'.join(re.findall(r'^#define HFI_(?:H2F_MSG_(?:INIT|FW_VERSION|PERF_TABLE|BW_TABLE|TEST)|MSG_CMD)\s+.*$',h,re.M))+'\n'
for name in ['a6xx_hfi_queue_table_header','a6xx_hfi_queue_header','a6xx_hfi_queue','a6xx_hfi_msg_gmu_init_cmd','a6xx_hfi_msg_fw_version','perf_level','a6xx_hfi_msg_perf_table_v1','a6xx_hfi_msg_bw_table','a6xx_hfi_msg_test']:code+=structure(h,name)+'\n'
for name in ['hfi_queue_table_header','hfi_queue_header','hfi_msg_hdr','hfi_msg_rsp','hfi_gmu_init_cmd','hfi_fw_version_cmd','arc_vote_desc','opp_desc','hfi_dcvstable_cmd','hfi_bwtable_cmd','hfi_test_cmd']:code+=structure(r11,name)+'\n'
correlation=re.search(r'if \((msg->msg_id == rsp->ret_hdr.id &&\s*msg->seqnum == rsp->ret_hdr.seqnum)\)',r11c).group(1)
code+='struct pending_msg{unsigned msg_id,seqnum;};\nstatic bool matches(unsigned id,unsigned seq,uint32_t echoed){struct pending_msg m={id,seq};struct pending_msg *msg=&m;struct hfi_msg_rsp response={0};struct hfi_msg_rsp *rsp=&response;memcpy(&rsp->ret_hdr,&echoed,4);return '+correlation+';}\n'
code+='''_Static_assert(sizeof(struct a6xx_hfi_queue_table_header)==24,"Linux header");
_Static_assert(sizeof(struct hfi_queue_table_header)==24,"R11 header");
_Static_assert(sizeof(struct hfi_queue_header)==sizeof(struct a6xx_hfi_queue_header),"queue schema");
_Static_assert(offsetof(struct hfi_queue_header,read_index)==40,"R11 read index");
_Static_assert(offsetof(struct a6xx_hfi_queue_header,read_index)==40,"Linux read index");
_Static_assert(sizeof(struct hfi_gmu_init_cmd)==sizeof(struct a6xx_hfi_msg_gmu_init_cmd),"init schema");
_Static_assert(sizeof(struct hfi_fw_version_cmd)==sizeof(struct a6xx_hfi_msg_fw_version),"version schema");
_Static_assert(sizeof(struct hfi_dcvstable_cmd)==sizeof(struct a6xx_hfi_msg_perf_table_v1),"legacy perf schema");
_Static_assert(sizeof(struct hfi_bwtable_cmd)==sizeof(struct a6xx_hfi_msg_bw_table),"BW schema");
struct a6xx_gmu_bo{void *virt;u64 iova;u32 size;};
struct a6xx_gmu{struct a6xx_gmu_bo hfi,debug;struct a6xx_hfi_queue queues[2];bool legacy;unsigned nr_gpu_freqs,nr_gmu_freqs;u32 gpu_freqs[16],gmu_freqs[4],gx_arc_votes[16],cx_arc_votes[4];};
'''
header=re.search(r'\*\(\(u32 \*\) data\) = .*?;',c,re.S).group()
code+='''static int a6xx_hfi_send_msg(struct a6xx_gmu *gmu,int id,void *data,u32 size,u32 *payload,u32 payload_size){u32 seqnum=1,dwords=size>>2;
'''+header+'''
struct hfi_msg_hdr oem={.id=id,.size=dwords,.type=0,.seqnum=seqnum};assert(memcmp(data,&oem,4)==0);fwrite(data,1,size,stdout);return 0;}
'''
for name in ['a6xx_hfi_queue_init','a6xx_hfi_init','a6xx_hfi_send_gmu_init','a6xx_hfi_get_fw_version','a6xx_hfi_send_perf_table_v1','a6xx_build_bw_table','a6xx_hfi_send_test']:code+=function(c,name)+'\n'
code+='''int main(void){assert(matches(0,1,0x00100000));assert(matches(0,1,0x00100500));assert(!matches(0,1,0x00100001));assert(!matches(0,1,0x00200000));u32 memory[4096]={0};struct a6xx_gmu g={.hfi={.virt=memory,.iova=0x60010000,.size=16384},.debug={.iova=0x60020000,.size=16384},.legacy=true,.nr_gpu_freqs=2,.nr_gmu_freqs=2,.gpu_freqs={0,257000000},.gmu_freqs={0,200000000},.gx_arc_votes={0,0x400101},.cx_arc_votes={0,0x300101}};
a6xx_hfi_init(&g);fwrite(memory,1,sizeof(memory),stdout);a6xx_hfi_send_gmu_init(&g,1);a6xx_hfi_get_fw_version(&g,NULL);a6xx_hfi_send_perf_table_v1(&g);struct a6xx_hfi_msg_bw_table bw={0};a6xx_build_bw_table(&bw);a6xx_hfi_send_msg(&g,HFI_H2F_MSG_BW_TABLE,&bw,sizeof(bw),NULL,0);a6xx_hfi_send_test(&g);return 0;}'''
(out/'hfi-source.c').write_text(code);subprocess.run(['cc','-std=gnu11',str(out/'hfi-source.c'),'-o',str(out/'hfi-source')],check=True);expected=subprocess.check_output([str(out/'hfi-source')]);actual=subprocess.check_output(['cargo','run','--quiet','--manifest-path',str(PKG/'Cargo.toml'),'--target-dir',str(out/'cargo'),'--example','hfi-vectors'],cwd=ROOT)
(out/'source.bin').write_bytes(expected);(out/'rust.bin').write_bytes(actual)
if actual!=expected:
 first=next((i for i,(x,y)in enumerate(zip(actual,expected))if x!=y),min(len(actual),len(expected)));raise AssertionError(f'HFI wire differs atbyte{first}, lengths{len(actual)}/{len(expected)}')
print('PASS: entire16384-byte Linux legacy queue image, R11 shared struct/header bitfields, INIT/FW_VERSION/PERF/BW/TEST production serializers; exact R11 ID+SEQ correlation accepts captured lengthless echo')
print('bytes',len(actual),'sha256',hashlib.sha256(actual).hexdigest())
print('Explicit source difference retained: Linux declares2queues/table-size120bytes; R11 declares3queues/table-size42dwords. Shared header is6words in both; queue IDs0/4 are the Linux A630 legacy path.')
