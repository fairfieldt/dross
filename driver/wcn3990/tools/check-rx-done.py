#!/usr/bin/env python3
"""Execute pinned upstream/R11 RX_DONE primitives; no hardware operations."""
import argparse,hashlib,json,re,subprocess
from pathlib import Path
p=argparse.ArgumentParser();p.add_argument('--upstream',type=Path,required=True);p.add_argument('--r11',type=Path,required=True);p.add_argument('--out',type=Path,required=True);a=p.parse_args()
root=Path(__file__).resolve().parents[3];out=a.out.resolve();out.mkdir(parents=True,exist_ok=True)
paths=[('UPSTREAM.json',a.upstream,'drivers/rpmsg/qcom_glink_native.c'),('SMEM-OWNER-UPSTREAM.json',a.r11,'drivers/soc/qcom/glink_smem_native_xprt.c')];sources=[]
for manifest,folder,name in paths:
 pin=next(x for x in json.loads((root/'driver/wcn3990'/manifest).read_text())if x['path']==name)
 data=(folder/name).read_bytes();assert len(data)==pin['bytes'] and hashlib.sha256(data).hexdigest()==pin['sha256'];sources.append(data.decode())
def function(s,name):
 matches=list(re.finditer(r'static [^;{}\n]+\b'+name+r'\([^;{}]*\)\s*\{',s));assert len(matches)==1
 start=matches[0].start();end=s.index('{',start)+1;depth=1
 while depth:depth+=(s[end]=='{')-(s[end]=='}');end+=1
 return s[start:end]
linux,r11=sources;case=r11.split('case RX_DONE_W_REUSE_CMD:',1)[1].split('\n\t\tdefault:',1)[0]
assert 'features' not in case
c=r'''#include <stdint.h>
#include <stdbool.h>
#include <stddef.h>
#include <assert.h>
#include <stdio.h>
typedef uint32_t u32;
#define ALIGN(x,a) (((x)+(a)-1)&~((a)-1))
#define spin_lock_irqsave(p,f) ((void)(p),(f)=0)
#define spin_unlock_irqrestore(p,f) ((void)(p),(void)(f))
#define trace_qcom_glink_cmd_rx_done_rx(...) ((void)0)
#define dev_err(...) ((void)0)
#define WRITE_ONCE(x,v) ((x)=(v))
struct glink_msg{u32 words[2];};
struct glink_core_rx_intent{bool in_use;u32 id;};
struct idr{void*entry;u32 key;};
struct glink_channel{struct idr riids;int intent_lock;bool intent_received;int intent_req_wq;};
struct qcom_glink{struct idr rcids;int idr_lock;};
static unsigned advanced,freed,woken;
static void qcom_glink_rx_advance(struct qcom_glink*g,unsigned n){(void)g;assert(n==8);advanced++;}
static void*idr_find(struct idr*i,u32 key){return i->key==key?i->entry:NULL;}
static void idr_remove(struct idr*i,u32 key){assert(key==i->key);i->entry=NULL;}
static void kfree(void*p){assert(p);freed++;}
static void wake_up_all(int*p){(void)p;woken++;}
struct glink_transport_if{int unused;};struct glink_core_version{u32 features;};
'''+function(linux,'qcom_glink_handle_rx_done')+'\n'+function(r11,'negotiate_features_v1')+r'''
static unsigned queued,done;static bool reuse_value;
static void queue_cmd(void*a,void*b,void*c){(void)a;(void)b;(void)c;queued++;}
static void done_cb(struct glink_transport_if*p,unsigned ch,unsigned intent,bool reuse){(void)p;assert(ch==7&&intent==55);done++;reuse_value=reuse;}
struct core_if{void(*rx_cmd_tx_done)(struct glink_transport_if*,unsigned,unsigned,bool);};
struct edge{int rx_lock;struct{struct core_if*glink_core_if_ptr;}xprt_if;};
static void r11_case(bool atomic_ctx){unsigned long flags=0;struct core_if core={done_cb};struct edge storage={.xprt_if={&core}},*einfo=&storage;struct{unsigned param1,param2;}cmd={7,55};switch(14){case 14:
'''+case+r'''
}}
int main(void){
 struct glink_core_version version={.features=4};assert(negotiate_features_v1(NULL,&version,1)==0);assert(negotiate_features_v1(NULL,&version,4)==4);
 r11_case(false);assert(done==1&&reuse_value&&queued==0);r11_case(true);assert(done==1&&queued==1);
 struct glink_core_rx_intent intent={.in_use=true,.id=55};struct glink_channel channel={.riids={&intent,55}};struct qcom_glink glink={.rcids={&channel,7}};
 qcom_glink_handle_rx_done(&glink,7,55,true);assert(!intent.in_use&&channel.riids.entry==&intent&&channel.intent_received&&woken==1&&freed==0);
 intent.in_use=true;qcom_glink_handle_rx_done(&glink,7,56,true);assert(intent.in_use&&woken==1);
 qcom_glink_handle_rx_done(&glink,8,55,true);assert(intent.in_use&&woken==1);
 qcom_glink_handle_rx_done(&glink,7,55,false);assert(!intent.in_use&&channel.riids.entry==NULL&&freed==1&&woken==1&&advanced==4);
 puts("Actual R11 features1&4=0, unconditional RX_DONE14 reuse callback; Linux actual channel/intent lookup and reusable completion PASS");
}
'''
# Actual callback's transport pointer type is irrelevant to this case fixture.
c=c.replace('struct glink_transport_if*p,unsigned ch','void*p,unsigned ch').replace('void(*rx_cmd_tx_done)(struct glink_transport_if*,','void(*rx_cmd_tx_done)(void*,')
(out/'oracle.c').write_text(c);subprocess.run(['cc','-std=c11','-Wall','-Wextra',str(out/'oracle.c'),'-o',str(out/'oracle')],check=True);subprocess.run([str(out/'oracle')],check=True)
print('Boundary: actual source bodies run; locks/IDR/allocation/callback effects instrumented; Rust retains stricter outstanding-in-use ownership requirement; no endpoint/hardware claim.')
