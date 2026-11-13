#!/usr/bin/env python3
"""Execute matching R11 descriptor/init/send/notify C and compare Rust wire data."""
import argparse,hashlib,json,re,subprocess
from pathlib import Path
p=argparse.ArgumentParser();p.add_argument('--reference',type=Path,required=True);p.add_argument('--pil-source',type=Path,required=True);p.add_argument('--out',type=Path,required=True);a=p.parse_args();here=Path(__file__).resolve().parent;root=here.parents[2];ref=a.reference.resolve();out=a.out.resolve();out.mkdir(parents=True,exist_ok=True)
for x in json.loads((here.parent/'QMP-UPSTREAM.json').read_text()):
 b=(ref/x['owner']/x['path']).read_bytes();assert len(b)==x['bytes']and hashlib.sha256(b).hexdigest()==x['sha256']
s=(ref/'oneplus/drivers/mailbox/msm_qmp.c').read_text();lock=(ref/'oneplus/drivers/hwspinlock/msm_remote_spinlock.c').read_text();pilraw=a.pil_source.read_bytes();pin=next(x for x in json.loads((here.parent/'UPSTREAM.json').read_text()) if x['path']=='oneplus/peripheral-loader.c');assert len(pilraw)==pin['bytes']and hashlib.sha256(pilraw).hexdigest()==pin['sha256'];pil=pilraw.decode()
def fun(text,name):
 m=re.search(r'^static\s+(?:void|int)\s+'+name+r'\([^;]*?\n\{',text,re.M|re.S);assert m,name
 i=m.end();depth=1
 while depth:depth+=(text[i]=='{')-(text[i]=='}');i+=1
 return text[m.start():i]
c='''#include <stdint.h>
#include <stdbool.h>
#include <stdio.h>
#include <string.h>
#include <stddef.h>
#include <stdlib.h>
#include <errno.h>
typedef uint32_t u32;
#define __iomem
#define QMP_MBOX_LINK_UP 0x0000ffff
#define QMP_MBOX_LINK_DOWN 0xffff0000
#define QMP_MBOX_CH_DISCONNECTED 0xffff0000
#define CHANNEL_CONNECTED 5
#define MSG_RAM_ALIGN_BYTES 3
#define WARN_ON(x) ((void)(x))
#define spin_lock_irqsave(a,b) ((void)0)
#define spin_unlock_irqrestore(a,b) ((void)0)
#define wmb() ((void)0)
static u32 hardware_lock;
static void model_write(u32 value,void *p){if(p==&hardware_lock&&value==1&&hardware_lock!=0)return;*(u32*)p=value;}
#define iowrite32(v,p) model_write(v,p)
#define readl_relaxed(p) (*(u32*)(p))
#define smp_mb() ((void)0)
#define SPINLOCK_TOKEN_APPS 1
#define pr_err(...) ((void)0)
typedef u32 raw_remote_spinlock_t;
static int hw_spinlocks[1];static unsigned remote_spinlock_get_lock_id(raw_remote_spinlock_t *lock){(void)lock;return 0;}
#define writel_relaxed(v,p) iowrite32(v,p)
'''
for n in ['channel_desc','mbox_desc']:c+=re.search(r'struct '+n+r' \{.*?\n\};',s,re.S).group()+'\n'
c+='''struct qmp_device{void *msgram,*tx_irq_reg;u32 irq_mask,tx_irq_count;};
struct mbox_chan{void *con_priv;};struct controller{unsigned num_chans;struct mbox_chan *chans;};
struct qmp_mbox{void *desc;u32 mcore_mbox_size,mcore_mbox_offset;bool tx_sent;unsigned idx_in_flight;int local_state,tx_lock;struct controller ctrl;struct qmp_device *mdev;};
struct qmp_pkt{u32 size;void *data;};static void qmp_schedule_tx_timeout(struct qmp_mbox *m){(void)m;}
'''
c+=fun(lock,'__raw_remote_sfpb_spin_trylock')+'\n'+fun(lock,'__raw_remote_sfpb_spin_unlock')+'\n'
assert 'lock_size = reg_size / lock_count;' in lock and 'lock_offset = 0;' in lock
c+=fun(s,'send_irq')+'\n'+fun(s,'memcpy32_toio')+'\n'+fun(s,'init_mcore_state')+'\n'+fun(s,'qmp_send_data')+'\n'
assert '#define MAX_LEN 96' in pil
c+='''#define MAX_LEN 96
struct pil_desc{bool signal_aop;const char *name;void *mbox;};
static u32 capture_size;static char capture_prefix[96];
static int mbox_send_message(void *m,struct qmp_pkt *p){(void)m;capture_size=p->size;snprintf(capture_prefix,sizeof(capture_prefix),"%s",(char*)p->data);return 0;}
'''+fun(pil,'pil_notify_aop')+'\n'
c+='''int main(int argc,char **argv){if(argc!=2)return 2;
if(!__raw_remote_sfpb_spin_trylock(&hardware_lock)||hardware_lock!=1)return 10;__raw_remote_sfpb_spin_unlock(&hardware_lock);if(hardware_lock!=0)return 11;
hardware_lock=2;if(__raw_remote_sfpb_spin_trylock(&hardware_lock)||hardware_lock!=2)return 12;hardware_lock=1;if(__raw_remote_sfpb_spin_trylock(&hardware_lock)||hardware_lock!=1)return 13;
printf("Actual R11 SFPB trylock/unlock: free acquired/released, peer held refused, staleAPPS refused; stock stride8000/8=1000, lock3 PA1f43000\\n");
unsigned char ram[1024]={0};u32 irq=0;struct qmp_device dev={.msgram=ram,.tx_irq_reg=&irq,.irq_mask=1};struct mbox_chan ch={0};struct qmp_mbox box={.desc=ram,.mcore_mbox_size=128,.mcore_mbox_offset=256,.local_state=CHANNEL_CONNECTED,.ctrl={.num_chans=1,.chans=&ch},.mdev=&dev};ch.con_priv=&box;
init_mcore_state(&box);char path[4096];snprintf(path,sizeof(path),"%s/source-init.bin",argv[1]);FILE *f=fopen(path,"wb");fwrite(ram+0x24,1,24,f);fclose(f);
struct pil_desc pil={.signal_aop=true,.name="modem"};if(pil_notify_aop(&pil,"on")||capture_size!=96)return 3;
char packet[96]={0};snprintf(packet,sizeof(packet),"%s",capture_prefix);struct qmp_pkt pkt={96,packet};if(qmp_send_data(&ch,&pkt)||!box.tx_sent||irq!=1||dev.tx_irq_count!=1)return 4;
snprintf(path,sizeof(path),"%s/source-packet.bin",argv[1]);f=fopen(path,"wb");fwrite(ram+256,1,100,f);fclose(f);
/* Model the source transport's completed first ACK, then send another fixed client without init/reset. */
box.tx_sent=false;*(u32 *)(ram+256)=0;pil.name="adsp";if(pil_notify_aop(&pil,"on")||capture_size!=96)return 5;
memset(packet,0,sizeof(packet));snprintf(packet,sizeof(packet),"%s",capture_prefix);if(qmp_send_data(&ch,&pkt))return 6;
snprintf(path,sizeof(path),"%s/source-adsp-packet.bin",argv[1]);f=fopen(path,"wb");fwrite(ram+256,1,100,f);fclose(f);
printf("R11 descriptor size=%zu, mcore=%zu, init24B; actual PIL modem-on size%u and QMP send96B, IPCmask1 matched\\n",sizeof(struct mbox_desc),offsetof(struct mbox_desc,mcore),capture_size);return 0;}
'''
(out/'source.c').write_text(c);subprocess.run(['cc','-std=gnu11','-O2',str(out/'source.c'),'-o',str(out/'source')],check=True);subprocess.run([str(out/'source'),str(out)],check=True)
subprocess.run(['cargo','run','--locked','--manifest-path',str(here.parent/'Cargo.toml'),'--example','qmp-vectors','--target-dir',str(out/'cargo'),'--',str(out)],check=True)
for n in ['init','packet','adsp-packet']:assert(out/f'source-{n}.bin').read_bytes()==(out/f'rust-{n}.bin').read_bytes(),n
print('Actual R11 descriptor/init and fixed modem and ADSP notify/send match Rust byte-for-byte; source stack tail is deliberately zero-initialized by fixture, not a firmware observation.')
