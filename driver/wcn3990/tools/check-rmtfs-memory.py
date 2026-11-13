#!/usr/bin/env python3
"""Execute actual R11 RFSA lookup and VMID-request bodies at modeled boundaries.

No provider, mapping, physical allocation, secure call or packet is activated.
"""
import argparse,hashlib,json,re,subprocess
from pathlib import Path
p=argparse.ArgumentParser();p.add_argument('--reference',type=Path,required=True);p.add_argument('--out',type=Path,required=True);a=p.parse_args();out=a.out.resolve();out.mkdir(parents=True,exist_ok=True)
pins=json.loads((Path(__file__).resolve().parents[1]/'RMTFS-MEMORY-UPSTREAM.json').read_text());by_url={x['url']:x for x in pins}
base='https://raw.githubusercontent.com/OnePlusOSS/android_kernel_oneplus_sdm845/1f584f0fefc7a67853f95b00880847a0d4302d1c/'
def read(name):
 pin=by_url[base+name];b=(a.reference/name).read_bytes();assert len(b)==pin['bytes']and hashlib.sha256(b).hexdigest()==pin['sha256'];return b.decode()
s=read('drivers/uio/msm_sharedmem/sharedmem_qmi.c');h=read('include/soc/qcom/secure_buffer.h');m=read('drivers/uio/msm_sharedmem/msm_sharedmem.c');q=read('drivers/soc/qcom/qmi_interface.c')
structs=s[s.index('struct shared_addr_entry {'):s.index('static struct qmi_handle')]
lookup=s[s.index('static int get_buffer_for_client('):s.index('static int sharedmem_qmi_get_buffer(')]
assign=m[m.index('static void setup_shared_ram_perms('):m.index('static int msm_sharedmem_probe(')]
assert 'shared_mem_size + SZ_8K' in m and 'shared_mem_pyhsical += SZ_4K' in m and 'dma_alloc_coherent('in m
values=h[h.index('enum vmid {'):h.index('#ifdef CONFIG_QCOM_SECURE_BUFFER')]
expression=re.search(r'instance_id = (\(\(svc_ops_options->service_vers & 0xFF\).*?);',q,re.S).group(1)
c=r'''#include <stdint.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdio.h>
#include <assert.h>
#include <errno.h>
typedef uint32_t u32;typedef uint64_t u64;typedef uint64_t phys_addr_t;
#define MPSS_RMTS_CLIENT_ID 1
#define SHARED_ADDR_ENTRY_NAME_MAX_LEN 10
#define pr_err(...) ((void)0)
#define pr_warn(...) ((void)0)
struct list_head {struct list_head *next;};
#define list_for_each(p,h) for(p=(h)->next;p!=(h);p=p->next)
#define list_entry(p,t,m) ((t*)((char*)(p)-offsetof(t,m)))
static int sharedmem_list_lock,depth,secure_calls,secure_return;
#define down_read(p) do{assert(!depth);depth++;}while(0)
#define up_read(p) do{assert(depth==1);depth--;}while(0)
'''+structs+values+r'''
static int hyp_assign_phys(phys_addr_t address,u64 bytes,u32*src,int ns,int*dest,int*perms,int nd){assert(address==0x90001000&&bytes==0x200000&&ns==1&&src[0]==3&&nd==2&&dest[0]==3&&dest[1]==15&&perms[0]==6&&perms[1]==6);secure_calls++;return secure_return;}
'''+lookup+assign+r'''
struct options {uint32_t service_vers,service_ins;};
static uint32_t packed(struct options *svc_ops_options){return '''+expression+r''';}
int main(void){struct shared_addr_list entry={.entry={.id=1,.size=0x200000,.address=0x90001000}};list.node.next=&entry.node;entry.node.next=&list.node;uint64_t address=0;
 unsigned sizes[]={1,4096,0x200000};for(unsigned i=0;i<3;i++){assert(get_buffer_for_client(1,sizes[i],&address)==0&&address==0x90001000&&!depth);}
 assert(entry.entry.request_count==3);address=0;assert(get_buffer_for_client(1,0,&address)==-ENOMEM&&!address&&!depth);assert(get_buffer_for_client(1,0x200001,&address)==-ENOMEM&&!address&&!depth);assert(get_buffer_for_client(2,1,&address)==-ENOENT&&!address&&!depth);
 list.node.next=&list.node;assert(get_buffer_for_client(1,4096,&address)==-ENOENT&&!depth);
 for(unsigned i=0;i<3;i++){secure_return=i==0?0:(i==1?-EINVAL:-ENOMEM);setup_shared_ram_perms(1,0x90001000,0x200000);assert(secure_calls==i+1);}
 setup_shared_ram_perms(2,0x90001000,0x200000);assert(secure_calls==3);
 struct options o={1,1};assert(packed(&o)==0x101);puts("Actual R11 RFSA lookup7cases,VMID3->3/15 RW three outcomes+wrong-client refusal,and raw0x101 packing PASS.");puts("Stock allocation source:2MiB+8KiB,interior+4KiB. Stock assignment helper warns on error;Dross must require definitive secure success before any buffer address publication.");puts("Only list/read-lock/secure-call boundaries modeled. No physical allocation,SCM,mapping,NV or service advertisement.");}
'''
(out/'oracle.c').write_text(c);subprocess.run(['cc','-std=gnu11','-w',str(out/'oracle.c'),'-o',str(out/'oracle')],check=True);subprocess.run([str(out/'oracle')],check=True)
