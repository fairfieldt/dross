#!/usr/bin/env python3
"""Execute pinned R11 HELLO/header/auto-server primitives beside Rust discovery."""
import argparse,hashlib,json,re,subprocess,os
from pathlib import Path
p=argparse.ArgumentParser();p.add_argument('--reference',type=Path,required=True);p.add_argument('--out',type=Path,required=True);a=p.parse_args()
root=Path(__file__).resolve().parents[3];out=a.out.resolve();out.mkdir(parents=True,exist_ok=True)
records=json.loads((root/'driver/wcn3990/GLINK-DISCOVERY-UPSTREAM.json').read_text())
for item in records:
 data=(a.reference/item['path']).read_bytes();assert len(data)==item['bytes'] and hashlib.sha256(data).hexdigest()==item['sha256'],item['path']
core=(a.reference/'net/ipc_router/ipc_router_core.c').read_text();h=(a.reference/'include/linux/ipc_router.h').read_text();xh=(a.reference/'include/linux/ipc_router_xprt.h').read_text()
def body_at(text,start):
 at=text.index('{',start);end=at+1;depth=1
 while depth:depth+=(text[end]=='{')-(text[end]=='}');end+=1
 return text[start:end]
def function(name):
 match=re.search(r'static [^;{}\n]+\b'+name+r'\([^;{}]*\)\s*\{',core);assert match,name
 return body_at(core,match.start())
header=body_at(xh,xh.index('struct rr_header_v1 {'))+';\n';control=body_at(h,h.index('union rr_control_msg {'))+';\n'
assignments=core[core.index('hdr->version = IPC_ROUTER_V1;',core.index('static int ipc_router_send_ctl_msg(')):];assignments=assignments[:assignments.index('hdr->dst_port_id = IPC_ROUTER_ADDRESS;')+len('hdr->dst_port_id = IPC_ROUTER_ADDRESS;')]
c=r'''#include <stdint.h>
#include <stddef.h>
#include <stdio.h>
#include <string.h>
#include <assert.h>
#include <errno.h>
typedef uint32_t u32;typedef uint16_t u16;
#define IPC_ROUTER_V1 1
#define IPC_ROUTER_VER_BITMASK ((1u<<1)|(1u<<3))
#define IPC_ROUTER_HELLO_MAGIC 0xe110
#define IPC_ROUTER_CHECKSUM_MASK 0xffff
#define IPC_ROUTER_NID_LOCAL 1
#define IPC_ROUTER_ADDRESS 0xffff
#define IPC_ROUTER_DUMMY_DEST_NODE 0xffffffff
#define IPCR_WORD_SIZE 4
#define IPC_ROUTER_CTRL_CMD_HELLO 2
#define IPC_ROUTER_CTRL_CMD_RESUME_TX 7
#define RT_HASH_SIZE 4
#define BITS_PER_BYTE 8
#define IPC_RTR_ERR(...) ((void)0)
#define down_read(p) ((void)(p))
#define up_read(p) ((void)(p))
#define kref_put(p,fn) ((void)(p))
#define fls wlfw_fls
static int fls(unsigned x){return x?32-__builtin_clz(x):0;}
struct msm_ipc_router_xprt{unsigned link_id;int(*set_version)(struct msm_ipc_router_xprt*,unsigned);};
struct msm_ipc_router_xprt_info{struct msm_ipc_router_xprt*xprt;u32 remote_node_id,initialized,hello_sent;};
struct list_head{void*entry;};
struct msm_ipc_routing_table_entry{struct list_head list;int ref;u32 node_id;struct msm_ipc_router_xprt_info*xprt_info;};
static struct list_head routing_table[4];static int server_list_lock_lha2,routing_table_lock_lha3;
#define list_for_each_entry(pos,head,member) for(pos=(head)->entry;pos;pos=NULL)
static struct msm_ipc_routing_table_entry remote_entry;static int server_lists,version_calls,wire_calls;static unsigned negotiated=1;
static struct msm_ipc_routing_table_entry*create_routing_table_entry(u32 node,struct msm_ipc_router_xprt_info*x){remote_entry.node_id=node;remote_entry.xprt_info=x;return &remote_entry;}
static int ipc_router_release_rtentry;
static int msm_ipc_router_send_server_list(u32 node,struct msm_ipc_router_xprt_info*x){assert(node==1&&x->initialized==1);server_lists++;return 0;}
static int set_version(struct msm_ipc_router_xprt*x,unsigned version){(void)x;version_calls++;negotiated=version;return 0;}
'''+header+control
c+='static unsigned char wire[52];\nstatic int ipc_router_send_ctl_msg(struct msm_ipc_router_xprt_info*xprt_info,union rr_control_msg*msg,u32 dst_node_id){struct rr_header_v1 header={0};struct rr_header_v1*hdr=&header;\n'+assignments+'\nmemcpy(wire,hdr,32);memcpy(wire+32,msg,20);wire_calls++;return 0;}\n'
for name in ['ipc_router_calc_checksum','do_version_negotiation','send_hello_msg','process_hello_msg']:c+=function(name)+'\n'
c+=r'''
int main(void){
 struct msm_ipc_router_xprt x={.link_id=1,.set_version=set_version};struct msm_ipc_router_xprt_info info={.xprt=&x};
 union rr_control_msg legacy={.cmd=2};ipc_router_send_ctl_msg(&info,&legacy,IPC_ROUTER_DUMMY_DEST_NODE);
 printf("legacy_hello ");for(unsigned i=0;i<52;i++)printf("%02x",wire[i]);puts("");
 assert(((struct rr_header_v1*)wire)->dst_node_id==0&&((struct rr_header_v1*)wire)->src_port_id==0xffff);
 do_version_negotiation(&info,&legacy);assert(version_calls==0&&negotiated==1);
 wire_calls=0;assert(send_hello_msg(&info)==0&&wire_calls==1);assert(send_hello_msg(&info)==0&&wire_calls==1);
 union rr_control_msg extended;memcpy(&extended,wire+32,20);assert(ipc_router_calc_checksum(&extended)==IPC_ROUTER_HELLO_MAGIC);
 do_version_negotiation(&info,&extended);assert(version_calls==1&&negotiated==3);
 version_calls=0;negotiated=1;info.hello_sent=0;struct rr_header_v1 peer={.version=1,.type=2,.src_node_id=2,.src_port_id=0xffff,.dst_node_id=0,.dst_port_id=0xffff,.size=20};
 struct msm_ipc_routing_table_entry local={.node_id=1};routing_table[0].entry=&local;
 assert(process_hello_msg(&info,&legacy,&peer)==0);assert(info.initialized==1&&info.remote_node_id==2&&server_lists==1&&version_calls==0&&negotiated==1);
 puts("actual legacy fallback, initial destination, HELLO one-shot and auto-server-list passed");
}
'''
(out/'oracle.c').write_text(c);subprocess.run(['cc','-std=c11','-Wall','-Wextra',str(out/'oracle.c'),'-o',str(out/'oracle')],check=True)
vectors=subprocess.check_output([str(out/'oracle')],text=True);(out/'vectors.txt').write_text(vectors);print(vectors)
env=dict(os.environ);env['WLFW_C_VECTORS']=str(out/'vectors.txt')
subprocess.run(['cargo','test','--locked','--manifest-path',str(root/'driver/wcn3990/Cargo.toml'),'--test','discovery','--target-dir',str(out/'cargo')],check=True,env=env,cwd=root)
print(json.dumps({'pins_verified':len(records),'C_functions':['ipc_router_calc_checksum','do_version_negotiation','send_hello_msg','process_hello_msg','ipc_router_send_ctl_msg exact header assignments'],'boundary':'Routing allocation/list/locks are instrumented; actual source control/header functions execute. Rust uses real Endpoint/Router with modeled FIFO effects. No hardware service/transport claim.'},indent=2))
