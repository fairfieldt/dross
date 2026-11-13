#!/usr/bin/env python3
"""Compile pinned original R11 SMP2P ID/header/create/write/kick routines on CPU.
No target map, actual hardware lock, firmware or IRQ operation occurs.
"""
import argparse,hashlib,json,re,subprocess
from pathlib import Path
p=argparse.ArgumentParser(description=__doc__);p.add_argument('--reference',type=Path,required=True);p.add_argument('--out',type=Path,required=True);a=p.parse_args()
root=Path(__file__).resolve().parents[3];out=a.out.resolve();out.mkdir(parents=True,exist_ok=True)
sha=lambda b:hashlib.sha256(b).hexdigest()
ref=a.reference/'r11-smp2p/oneplus';files=[ref/'msm_smp2p.c',ref/'smp2p_private.h',ref/'smp2p_private_api.h',a.reference/'r11-smem/include/soc/qcom/smem.h']
expected={'msm_smp2p.c':'47098b78c58dc44e660ad0fa82239f03a2c7f4818de50ae3a38c988a6d3d6173','smp2p_private_api.h':'832dd7ca16455b707c9d218f2fd7a3acf52c74225993f2c3c3ccda8c3ad3b871','smem.h':'a51ae5f6388e7ed604a06473c6dddd3baab5394c01334ba258bc1e25eefd4597'}
for f in files:
 if f.name in expected:assert sha(f.read_bytes())==expected[f.name]
source,header,api,smem=[f.read_text()for f in files]
def fn(name):
 m=re.search(r'^(?:static )?(?:void|int) '+name+r'\([^;]*?\n\{',source,re.M|re.S);assert m,name
 n,depth=m.end(),1
 while depth:depth+=(source[n]=='{')-(source[n]=='}');n+=1
 return source[m.start():n]
def struct(text,name):return re.search(r'struct '+name+r' \{.*?\n\};',text,re.S)[0]
enums=re.findall(r'enum \{.*?\n\};',smem,re.S);smem_enum=next(s for s in enums if 'SMEM_SMP2P_APPS_BASE' in s)
code=r'''#include <stdint.h>
#include <stdbool.h>
#include <stdio.h>
#include <string.h>
#include <stdlib.h>
#include <errno.h>
#define __iomem
#define SMP2P_MAX_ENTRY_NAME 16
#define BIT(n) (1u<<(n))
#define SMP2P_DBG(...) ((void)0)
#define SMP2P_ERR(...) ((void)0)
#define memcpy_toio memcpy
#define memcpy_fromio memcpy
#define SMP2P_OPEN 1
#define SMP2P_EDGE_STATE_OPENED 2
#define raw_notifier_call_chain(...) ((void)0)
#define SMEM_NUM_SMD_STREAM_CHANNELS 64
static uint32_t irq,trace[128];static unsigned count,barriers;
static void wmb(void){barriers++;}
static void writel_relaxed(uint32_t v,uint32_t*p){*p=v;if(p==&irq)trace[count++]=v;}
static void smp2p_remote_mock_rx_interrupt(void){abort();}
'''
code+=next(s for s in re.findall(r'enum \{.*?\n\};',api,re.S) if 'SMP2P_APPS_PROC' in s)+'\n'+smem_enum+'\n'
code+=header[header.index('#define SMP2P_MAX_ENTRY '):header.index('/* Loopback Command Macros */')]
for name in ['smp2p_smem','smp2p_entry_v1','smp2p_smem_item']:code+=struct(header,name)+'\n'
code+='''struct msm_smp2p_out{int remote_pid;char name[16];uint32_t*l_smp2p_entry;int msm_smp2p_notifier_list;};
struct ops{void(*find_entry)(struct smp2p_smem*,uint32_t,char*,uint32_t**,int*);};
struct smp2p_out_list_item{int smem_edge_state;struct smp2p_smem*smem_edge_out;struct ops*ops_ptr;};static struct smp2p_out_list_item out_list[16];
struct intcfg{const char*name;uint32_t out_interrupt_count,out_int_mask;uint32_t*out_int_ptr;};static struct intcfg smp2p_int_cfgs[16];
static void smp2p_send_interrupt(int remote_pid);
'''
names=['smp2p_get_smem_item_id','smp2p_find_entry_v1','smp2p_out_create_v1','smp2p_out_write_v1','smp2p_init_header','smp2p_send_interrupt']
for name in names:code+=fn(name)+'\n'
code+=r'''int main(int argc,char**argv){if(argc!=2)return 2;
if(smp2p_get_smem_item_id(0,2)!=429||smp2p_get_smem_item_id(2,0)!=443)return 3;
struct smp2p_smem_item item={0};struct ops ops={smp2p_find_entry_v1};
out_list[2]=(struct smp2p_out_list_item){2,&item.header,&ops};smp2p_int_cfgs[2]=(struct intcfg){"adsp",0,0x400,&irq};
smp2p_init_header(&item.header,0,2,1,1);if(barriers!=1||item.header.feature_version!=0x101||item.header.valid_total_ent!=16)return 4;
struct msm_smp2p_out handle={.remote_pid=2,.name="master-kernel"};
if(smp2p_out_create_v1(&handle)||smp2p_out_write_v1(&handle,0))return 5;
if(count!=4||trace[0]!=0x400||trace[1]!=0||trace[2]!=0x400||trace[3]!=0||sizeof(item)!=340)return 6;
FILE*f=fopen(argv[1],"wb");fwrite(&item,1,sizeof(item),f);fclose(f);
printf("original R11 IDs429/443,340B header/create/write image, IPC400/0 and release barriers PASS\n");return 0;}
'''
(out/'oracle.c').write_text(code);command=['cc','-std=gnu11','-O2','-Wall','-Wextra','-Werror','-Wno-pointer-sign','-Wno-sign-compare',str(out/'oracle.c'),'-o',str(out/'oracle')];subprocess.run(command,check=True);subprocess.run([str(out/'oracle'),str(out/'original.bin')],check=True)
rust=root/'driver/qcom-audio/src/adsp_smp2p.rs'
(out/'compare.rs').write_text('#[path='+json.dumps(str(rust))+']mod edge;fn main(){let b=std::fs::read(std::env::args().nth(1).unwrap()).unwrap();assert_eq!(b,edge::outbound_image());println!("actual Rust host2 outbound equals original C");}')
subprocess.run(['rustc','--edition=2024','--crate-name','lpass_compare',str(out/'compare.rs'),'-o',str(out/'compare')],check=True);subprocess.run([str(out/'compare'),str(out/'original.bin')],check=True)
subprocess.run(['rustc','--edition=2024','--test',str(rust),'-o',str(out/'tests')],check=True);subprocess.run([str(out/'tests')],check=True)
record={'pass':True,'scope':__doc__,'sources':{str(f.relative_to(a.reference)):sha(f.read_bytes()) for f in files},'actual_original_functions':{n:sha(fn(n).encode())for n in names},'rust':{str(rust.relative_to(root)):sha(rust.read_bytes())},'compiler':command,'image_sha256':sha((out/'original.bin').read_bytes())};(out/'comparison.json').write_text(json.dumps(record,indent=2)+'\n');print(json.dumps(record,indent=2))
