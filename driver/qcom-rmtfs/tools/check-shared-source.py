#!/usr/bin/env python3
"""Compare fixed RFSA plan to actual pinned Linux/R11 assignment primitives."""
import argparse,hashlib,json,re,subprocess
from pathlib import Path
p=argparse.ArgumentParser();p.add_argument('--reference',type=Path,required=True);p.add_argument('--out',type=Path,required=True);a=p.parse_args();root=Path(__file__).resolve().parents[3];out=a.out.resolve();out.mkdir(parents=True,exist_ok=True)
pins=json.loads((root/'driver/qcom-mss/UPSTREAM.json').read_text())
def read(name):
 pin=next(x for x in pins if x['path']==name);b=(a.reference/name).read_bytes();assert len(b)==pin['bytes']and hashlib.sha256(b).hexdigest()==pin['sha256'];return b.decode()
def function(text,name):
 m=re.search(r'^(?:static\s+)?(?:int|bool|void)\s+'+name+r'\([^;]*?\n\{',text,re.M|re.S);assert m,name
 end=m.end();depth=1
 while depth:depth+=(text[end]=='{')-(text[end]=='}');end+=1
 return text[m.start():end]
def macros(text,pattern):
 result='';lines=iter(text.splitlines())
 for line in lines:
  if re.match(r'#define\s+'+pattern+r'\b',line):
   result+=line+'\n'
   while line.rstrip().endswith(chr(92)):line=next(lines);result+=line+'\n'
 return result
s=read('drivers/firmware/qcom/qcom_scm.c');h=read('drivers/firmware/qcom/qcom_scm.h');down=read('oneplus/secure_buffer.c')
c=r'''#include <stdint.h>
#include <stdlib.h>
#include <stdio.h>
#include <string.h>
#include <stddef.h>
#include <errno.h>
#include <assert.h>
typedef uint32_t u32;typedef uint64_t u64;typedef uint32_t __le32;typedef uint64_t __le64;typedef uint64_t phys_addr_t;
#define BIT(n) (1ull<<(n))
#define ALIGN(v,n) (((v)+(n)-1)&~((n)-1))
#define SZ_64 64
#define BITS_PER_TYPE(t) (8*sizeof(t))
#define hweight64(x) __builtin_popcountll(x)
#define cpu_to_le32(x) (x)
#define cpu_to_le64(x) (x)
#define GFP_KERNEL 0
#define __free(x)
#define dev_err(...) ((void)0)
#define QCOM_SCM_RO 1
#define QCOM_SCM_VAL 0
struct device{int unused;};struct qcom_scm_vmperm{int vmid,perm;};
struct qcom_scm_desc {unsigned svc,cmd,arginfo;unsigned long long args[10];unsigned owner;};
struct qcom_scm_res {unsigned long long result[3];};
struct scm {struct device *dev;void *mempool;};static struct scm scm_instance;static struct scm *__scm=&scm_instance;
static unsigned char *allocation;static size_t alloc_size;static struct qcom_scm_desc last;
static void *qcom_tzmem_alloc(void *pool,size_t n,int flags){allocation=calloc(1,n);alloc_size=n;return allocation;}
static phys_addr_t qcom_tzmem_to_phys(void *p){return 0x91000000+(uintptr_t)p-(uintptr_t)allocation;}
static int qcom_scm_call(struct device *dev,struct qcom_scm_desc *desc,struct qcom_scm_res *res){last=*desc;res->result[0]=0;return 0;}
'''
for n in ['qcom_scm_current_perm_info','qcom_scm_mem_map_info']:c+=re.search(r'struct '+n+r' \{.*?\n\};',s,re.S).group()+'\n'
c+=macros(h,r'(?:QCOM_SCM_ARGS_IMPL|QCOM_SCM_ARGS|QCOM_SCM_SVC_MP|QCOM_SCM_MP_ASSIGN)')+'\n#define ARM_SMCCC_OWNER_SIP 2\n'
c+=function(s,'__qcom_scm_assign_mem')+'\n'+function(s,'qcom_scm_assign_mem')+'\n'
c+=re.search(r'struct dest_vm_and_perm_info \{.*?\n\};',down,re.S).group()+'\n#define PAGE_SIZE 4096\n#define kzalloc(n,g) calloc(1,n)\n'
start=down.index('static struct dest_vm_and_perm_info *\npopulate_dest_info');end=down.index('\n}',start)+2;c+=down[start:end]+'\n'
c+=r'''int main(int argc,char **argv){assert(argc==2);uint64_t owners=1ull<<3;struct qcom_scm_vmperm perms[]={{3,6},{15,6}};
 assert(qcom_scm_assign_mem(0x90001000,0x200000,&owners,perms,2)==0);assert(owners==((1ull<<3)|(1ull<<15)));
 assert(last.svc==12&&last.cmd==22&&last.arginfo==0x1117&&alloc_size==192);
 assert(last.args[0]==0x91000040&&last.args[1]==16&&last.args[2]==0x91000000&&last.args[3]==4&&last.args[4]==0x91000080&&last.args[5]==48&&last.args[6]==0);
 unsigned char bytes[256]={0};memcpy(bytes,allocation,192);for(unsigned i=0;i<4;i++)memcpy(bytes+192+i*8,&last.args[i+3],8);
 int ids[]={3,15},rights[]={6,6};size_t n;void *dest=populate_dest_info(ids,2,rights,&n);assert(n==48&&memcmp(dest,bytes+128,n)==0);
 FILE *f=fopen(argv[1],"wb");assert(f);assert(fwrite(bytes,1,sizeof(bytes),f)==256);fclose(f);free(dest);free(allocation);puts("Actual Linux shared ASSIGN192B +R11 destination48B, extended args and fixed ownership mask PASS; allocator/SCM are CPU boundaries.");}
'''
(out/'oracle.c').write_text(c);subprocess.run(['cc','-std=gnu11','-O2',str(out/'oracle.c'),'-o',str(out/'oracle')],check=True);subprocess.run([str(out/'oracle'),str(out/'descriptor.bin')],check=True)
rs='#[path='+json.dumps(str(root/'driver/qcom-rmtfs/src/shared.rs'))+']mod shared;fn main(){let p=shared::Plan::new(0x90000000,shared::OWNED_BYTES,0x91000000).unwrap();let c=std::fs::read(std::env::args().nth(1).unwrap()).unwrap();assert_eq!(p.bytes().as_slice(),c);println!("Rust fixed RFSA descriptor matches all256 bytes from actual Linux/R11 primitives");}'
(out/'check.rs').write_text(rs);subprocess.run(['rustc','--edition=2024','-Awarnings',str(out/'check.rs'),'-o',str(out/'check')],check=True);subprocess.run([str(out/'check'),str(out/'descriptor.bin')],check=True)
print(json.dumps({'scope':__doc__,'source_sha256':{n:hashlib.sha256((a.reference/n).read_bytes()).hexdigest()for n in ['drivers/firmware/qcom/qcom_scm.c','drivers/firmware/qcom/qcom_scm.h','oneplus/secure_buffer.c']},'planner_sha256':hashlib.sha256((root/'driver/qcom-rmtfs/src/shared.rs').read_bytes()).hexdigest(),'hardware_operations':0},indent=2))
