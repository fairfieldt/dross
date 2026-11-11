#!/usr/bin/env python3
"""Execute pinned Linux ownership serialization and OnePlus Q6v65 reset code."""
import argparse,hashlib,json,re,subprocess,urllib.request
from pathlib import Path
p=argparse.ArgumentParser(description=__doc__);p.add_argument('--reference',type=Path,required=True);p.add_argument('--firmware',type=Path,required=True);p.add_argument('--out',type=Path,required=True);p.add_argument('--fetch',action='store_true');a=p.parse_args()
here=Path(__file__).resolve().parent;ref=a.reference.resolve();out=a.out.resolve();out.mkdir(parents=True,exist_ok=True)
for item in json.loads((here.parent/'UPSTREAM.json').read_text()):
 f=ref/item['path']
 if not f.exists() and a.fetch:
  b=urllib.request.urlopen(item['url']).read();assert hashlib.sha256(b).hexdigest()==item['sha256'];f.parent.mkdir(parents=True,exist_ok=True);f.write_bytes(b)
 b=f.read_bytes();assert len(b)==item['bytes'] and hashlib.sha256(b).hexdigest()==item['sha256'],item['path']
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
downstream=(ref/'oneplus/secure_buffer.c').read_text()
scm=(ref/'drivers/firmware/qcom/qcom_scm.c').read_text();h=(ref/'drivers/firmware/qcom/qcom_scm.h').read_text();q6=(ref/'oneplus/pil-q6v5.c').read_text();smp=(ref/'oneplus/msm_smp2p.c').read_text();smph=(ref/'oneplus/smp2p_private.h').read_text()
code='''#include <stdint.h>
#include <stdlib.h>
#include <stdio.h>
#include <string.h>
#include <stddef.h>
#include <errno.h>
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
static void *qcom_tzmem_alloc(void *pool,size_t n,int flags){(void)pool;(void)flags;allocation=calloc(1,n);alloc_size=n;return allocation;}
static phys_addr_t qcom_tzmem_to_phys(void *p){return 0x88000000+(uintptr_t)p-(uintptr_t)allocation;}
static int qcom_scm_call(struct device *dev,struct qcom_scm_desc *desc,struct qcom_scm_res *res){(void)dev;last=*desc;res->result[0]=0;return 0;}
'''
for n in ['qcom_scm_current_perm_info','qcom_scm_mem_map_info']:code+=re.search(r'struct '+n+r' \{.*?\n\};',scm,re.S).group()+'\n'
code+=macros(h,r'(?:QCOM_SCM_ARGS_IMPL|QCOM_SCM_ARGS|QCOM_SCM_SVC_MP|QCOM_SCM_MP_ASSIGN)')+'\n#define ARM_SMCCC_OWNER_SIP 2\n'
code+=function(scm,'__qcom_scm_assign_mem')+'\n'+function(scm,'qcom_scm_assign_mem')+'\n'
code+='''
struct pil_desc {void *dev;};struct q6v5_data {struct pil_desc desc;void *reg_base,*rmb_base;};
#define container_of(p,t,m) ((t *)((char *)(p)-offsetof(t,m)))
static struct q6v5_data *current_q6;static unsigned nw;static unsigned wr[3][2];static unsigned sleep_reads;
static u32 readl_relaxed(void *p){uintptr_t at=(uintptr_t)p;if(at==(uintptr_t)current_q6->reg_base+0x3c){sleep_reads++;return 0x80;}return 1;}
static void writel_relaxed(u32 v,void *p){uintptr_t at=(uintptr_t)p;if(current_q6&&at>=(uintptr_t)current_q6->reg_base&&at<(uintptr_t)current_q6->reg_base+0x1000){if(nw>=3)abort();wr[nw][0]=at-(uintptr_t)current_q6->reg_base;wr[nw++][1]=v;}else{memcpy(p,&v,4);}}
#define mb() ((void)0)
#define udelay(x) ((void)0)
#define readl_poll_timeout(addr,val,cond,delay,timeout) ({int r=-ETIMEDOUT;for(int i=0;i<1000;i++){val=readl_relaxed(addr);if(cond){r=0;break;}}r;})
static int pil_mss_assert_resets(struct q6v5_data *p){(void)p;abort();}
static int pil_mss_deassert_resets(struct q6v5_data *p){(void)p;abort();}
'''
code+=macros(q6,r'(?:QDSP6SS_SLEEP|QDSP6SS_BOOT_CORE_START|QDSP6SS_BOOT_CMD|MSS_STATUS|SLEEP_CHECK_MAX_LOOPS|BOOT_FSM_TIMEOUT)')
code+=function(q6,'__pil_q6v65_reset')+'\n'
code+=re.search(r'struct dest_vm_and_perm_info \{.*?\n\};',downstream,re.S).group()+'\n#define PAGE_SIZE 4096\n#define kzalloc(n,g) calloc(1,n)\n'
start=downstream.index('static struct dest_vm_and_perm_info *\npopulate_dest_info');end=downstream.index('\n}',start)+2
code+=downstream[start:end]+'\n'
code+='#define __iomem\n#define wmb() ((void)0)\n#define SMP2P_MAX_ENTRY_NAME 16\n'+macros(smph,r'SMP2P_\w+')
for name in ['smp2p_smem','smp2p_entry_v1','smp2p_smem_item']:code+=re.search(r'struct '+name+r' \{.*?\n\};',smph,re.S).group()+'\n'
code+=function(smp,'smp2p_init_header')+'\n'


code+='''int main(int argc,char **argv){if(argc!=2)return 2;
 const char *names[]={"hlos-q6","q6-hlos","shared-q6"};
 uint64_t sources[]={1ull<<3,1ull<<15,(1ull<<3)|(1ull<<15)};
 for(unsigned i=0;i<3;i++){
 struct qcom_scm_vmperm dest={i==1?3:15,i==1?7:6};uint64_t owners=sources[i];
 if(qcom_scm_assign_mem(0x8e000000,0x7800000,&owners,&dest,1))return 3;
 if(last.svc!=12||last.cmd!=22||last.arginfo!=0x1117||last.args[0]!=0x88000040||last.args[1]!=16||last.args[2]!=0x88000000||last.args[4]!=0x88000080)return 4;
 char path[4096];snprintf(path,sizeof(path),"%s/%s.bin",argv[1],names[i]);FILE *f=fopen(path,"wb");fwrite(allocation,1,alloc_size,f);fclose(f);free(allocation);
 }
 int vmids[]={3,15},perms[]={6,6};size_t dest_size;void *dest=populate_dest_info(vmids,2,perms,&dest_size);
 char sharedpath[4096];snprintf(sharedpath,sizeof(sharedpath),"%s/shared-dest.bin",argv[1]);FILE *shared=fopen(sharedpath,"wb");fwrite(dest,1,dest_size,shared);fclose(shared);free(dest);
 struct q6v5_data q={.reg_base=(void *)0x4080000,.rmb_base=(void *)0x4180000};current_q6=&q;
 if(__pil_q6v65_reset(&q.desc))return 5;
 if(nw!=3||wr[0][0]!=0x3c||wr[0][1]!=0x81||wr[1][0]!=0x400||wr[1][1]!=1||wr[2][0]!=0x404||wr[2][1]!=1)return 6;
 struct smp2p_smem_item item={0};if(sizeof(item)!=340||offsetof(struct smp2p_smem_item,entries)!=20)return 7;
 smp2p_init_header(&item.header,0,1,1,1);memcpy(item.entries[0].name,"master-kernel",13);SMP2P_SET_ENT_VALID(item.header.valid_total_ent,1);
 char smppath[4096];snprintf(smppath,sizeof(smppath),"%s/smp2p-outbound.bin",argv[1]);FILE *sf=fopen(smppath,"wb");fwrite(&item,1,sizeof(item),sf);fclose(sf);
 printf("actual OnePlus Q6v65: SLEEP+3c RMW0x81; BOOT+400=1; BOOT_CMD+404=1; sleep_reads=%u\\n",sleep_reads);
 printf("actual Linux MP ASSIGN descriptor arginfo=%#x, source/range/dest192B layout checked\\n",last.arginfo);
 return 0;}
'''
(out/'source.c').write_text(code);subprocess.run(['cc','-std=gnu11','-O2',str(out/'source.c'),'-o',str(out/'source')],check=True)
subprocess.run([str(out/'source'),str(out)],check=True)
rust=out/'rust';subprocess.run(['cargo','run','--manifest-path',str(here.parent/'Cargo.toml'),'--locked','--example','inspect-oem','--target-dir',str(out/'cargo'),'--',str(a.firmware.resolve()),str(rust)],check=True)
for name in ['hlos-q6','q6-hlos','shared-q6']:
 actual=(out/(name+'.bin')).read_bytes();planned=(rust/(name+'.bin')).read_bytes();assert actual==planned[:192],name
assert (out/'shared-dest.bin').read_bytes()==(rust/'hlos-shared.bin').read_bytes()[128:176]
print('Rust byte-for-byte matches actual Linux ownership structures for three lifecycle transitions.')

assert (out/'smp2p-outbound.bin').read_bytes()==(rust/'smp2p-outbound.bin').read_bytes()
print('Actual OnePlus SMP2P header macros/init produce identical340B modem outbound item.')
