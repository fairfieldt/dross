#!/usr/bin/env python3
"""Run real R11 allocator/FIFO primitives and compare scoped Rust publication."""
import argparse,hashlib,json,re,subprocess,urllib.request
from pathlib import Path
p=argparse.ArgumentParser(description=__doc__);p.add_argument('--reference',type=Path,required=True);p.add_argument('--out',type=Path,required=True);p.add_argument('--fetch',action='store_true');a=p.parse_args();here=Path(__file__).resolve().parent;ref=a.reference.resolve();out=a.out.resolve();out.mkdir(parents=True,exist_ok=True)
for item in json.loads((here.parent/'SMEM-OWNER-UPSTREAM.json').read_text()):
 f=ref/item['path']
 if not f.exists() and a.fetch:
  b=urllib.request.urlopen(item['url']).read();assert hashlib.sha256(b).hexdigest()==item['sha256'];f.parent.mkdir(parents=True,exist_ok=True);f.write_bytes(b)
 b=f.read_bytes();assert len(b)==item['bytes']and hashlib.sha256(b).hexdigest()==item['sha256']
smem=(ref/'drivers/soc/qcom/msm_smem.c').read_text();h=(ref/'include/soc/qcom/smem.h').read_text();glink=(ref/'drivers/soc/qcom/glink_smem_native_xprt.c').read_text()
def function(text,name):
 m=re.search(r'^static\s+(?:void\s*\*|int|uint32_t)\s*'+name+r'\([^;]*?\n\{',text,re.M|re.S);assert m,name
 end=m.end();depth=1
 while depth:depth+=(text[end]=='{')-(text[end]=='}');end+=1
 return text[m.start():end]
def macros(text,pattern):
 lines=iter(text.splitlines());result=''
 for line in lines:
  if re.match(r'#define\s+'+pattern+r'\b',line):
   result+=line+'\n'
   while line.rstrip().endswith(chr(92)):line=next(lines);result+=line+'\n'
 return result
code='''#include <stdint.h>
#include <stdlib.h>
#include <stdio.h>
#include <string.h>
#include <errno.h>
#define ALIGN(v,n) (((v)+(n)-1)&~((n)-1))
#define __iomem
#define WARN_ON(v) (v)
#define WARN_ON_ONCE(v) ((void)(v))
#define BUG() abort()
#define SMEM_INFO(...) ((void)0)
#define LOG_ERR(...) ((void)0)
#define unlikely(v) (v)
#define wmb() ((void)0)
#define IS_ERR(p) ((uintptr_t)(p)>=(uintptr_t)-4095)
#define PTR_ERR(p) ((intptr_t)(p))
#define readl_relaxed(p) (*(uint32_t *)(p))
'''
code+=re.search(r'enum \{\s*SMEM_APPS,.*?NUM_SMEM_SUBSYSTEMS,\s*\};',h,re.S).group()+'\n'
code+=macros(h,r'SMEM_ITEM_CACHED_FLAG')+macros(smem,r'(?:SMEM_TOC_MAX_EXCLUSIONS|SMEM_PART_HDR_IDENTIFIER|SMEM_ALLOCATION_CANARY|SMEM_COMM_HOST)')
for name in ['smem_toc_entry','smem_toc','smem_partition_header','smem_partition_allocation_header','smem_partition_info']:code+=re.search(r'struct '+name+r' \{.*?\n\};',smem,re.S).group()+'\n'
code+='''static unsigned char *smem_ram_base;static struct smem_partition_info partitions[NUM_SMEM_SUBSYSTEMS],comm_partition;static struct smem_toc *table;
static struct smem_toc *smem_get_toc(void){return table;}
'''+function(smem,'alloc_item_secure')+'\n'
code+=re.search(r'struct channel_desc \{.*?\n\};',glink,re.S).group()+'\n'+macros(glink,r'FIFO_FULL_RESERVE')
code+='''struct edge_info{struct channel_desc *tx_ch_desc,*rx_ch_desc;uint32_t tx_fifo_size,rx_fifo_size;void *tx_fifo,*rx_fifo;void *(*read_from_fifo)(void *,const void *,size_t);void *(*write_to_fifo)(void *,const void *,size_t);};
static unsigned kicks;static void send_irq(struct edge_info *e){(void)e;kicks++;}
'''+function(glink,'fifo_read')+'\n'+function(glink,'fifo_write_body')+'\n'+function(glink,'fifo_write')+'\n'
code+='''int main(int argc,char **argv){if(argc!=2)return 2;smem_ram_base=calloc(1,0x200000);table=calloc(1,sizeof(*table)+sizeof(table->entry[0]));table->entry[0].size=0x7c000;partitions[1].offset=0xb9000;partitions[1].size_cacheline=32;
struct smem_partition_header *p=(void *)(smem_ram_base+0xb9000);p->identifier=SMEM_PART_HDR_IDENTIFIER;p->host1=1;p->size=0x7c000;p->offset_free_uncached=32;p->offset_free_cached=p->size;
unsigned ids[]={428,478,479},sizes[]={340,32,16384};void *payload[3];for(unsigned i=0;i<3;i++){payload[i]=alloc_item_secure(ids[i],sizes[i],1,0);if(!payload[i])return 3;}
char path[4096];snprintf(path,sizeof(path),"%s/source-allocator-metadata.bin",argv[1]);FILE *f=fopen(path,"wb");fwrite(p,1,sizeof(*p),f);for(unsigned i=0;i<3;i++)fwrite((char *)payload[i]-16,1,16,f);fclose(f);
snprintf(path,sizeof(path),"%s/source-payload-records.bin",argv[1]);f=fopen(path,"wb");for(unsigned i=0;i<3;i++){uint32_t values[]={ids[i],(char *)payload[i]-(char *)smem_ram_base,sizes[i]};fwrite(values,1,sizeof(values),f);}fclose(f);
uint32_t words[]={128,24,32,40,0x11111111,0x22222222,0x33333333,0x44444444};unsigned char tx[16384]={0},rx[16384]={0},data[8]={0x5a};struct edge_info e={.tx_ch_desc=(void *)words,.rx_ch_desc=(void *)(words+2),.tx_fifo_size=16384,.rx_fifo_size=16384,.tx_fifo=tx,.rx_fifo=rx,.read_from_fifo=memcpy,.write_to_fifo=memcpy};
'''
# These exact host-index initialization statements occur in real R11 SSR/probe
# paths. Do not reset either peer-owned word while comparing FIFO primitives.
for statement in ['einfo->tx_ch_desc->write_index = 0;','einfo->rx_ch_desc->read_index = 0;']:
 assert statement in glink;code+=statement.replace('einfo->','e.')+'\n'
code+='''if(fifo_write(&e,data,8)!=8||fifo_read(&e,data,8)!=8||kicks!=1)return 4;
snprintf(path,sizeof(path),"%s/source-glink-descriptor.bin",argv[1]);f=fopen(path,"wb");fwrite(words,1,sizeof(words),f);fclose(f);
printf("actual R11 alloc_item_secure: IDs428/478/479, free=%#x; actual FIFO write/read preserve peer indices and reserved words\\n",p->offset_free_uncached);free(table);free(smem_ram_base);return 0;}
'''
(out/'source.c').write_text(code);subprocess.run(['cc','-std=gnu11','-O2',str(out/'source.c'),'-o',str(out/'source')],check=True);subprocess.run([str(out/'source'),str(out)],check=True)
subprocess.run(['cargo','run','--manifest-path',str(here.parent/'Cargo.toml'),'--locked','--example','smem-owner-vectors','--target-dir',str(out/'cargo'),'--',str(out)],check=True)
for name in ['allocator-metadata','payload-records','glink-descriptor']:
 assert (out/f'source-{name}.bin').read_bytes()==(out/f'rust-{name}.bin').read_bytes(),name
print('Rust allocator headers/publication and GLINK indices match actual R11 primitive outputs byte-for-byte; host execution only.')
