#!/usr/bin/env python3
"""Execute pinned RMTFS1..4 and R11 RFSA bodies; compare pure Rust wire/effects.

All backing bytes are synthetic CPU RAM. No NV file is opened and no service,
physical buffer, secure call, mapping or kernel provider is installed.
"""
import argparse,hashlib,json,os,subprocess
from pathlib import Path
p=argparse.ArgumentParser();p.add_argument('--reference',type=Path,required=True);p.add_argument('--r11-reference',type=Path,required=True);p.add_argument('--out',type=Path,required=True);a=p.parse_args();root=Path(__file__).resolve().parents[3];out=a.out.resolve();out.mkdir(parents=True,exist_ok=True)
for pin in json.loads((root/'driver/qcom-rmtfs/SOURCE.json').read_text()):
 name=pin['path'];path=a.r11_reference/name.removeprefix('oneplus/')if name.startswith('oneplus/')else a.reference/name;b=path.read_bytes();assert len(b)==pin['bytes']and hashlib.sha256(b).hexdigest()==pin['sha256'],name
s=(a.reference/'rmtfs/rmtfs.c').read_text();handlers=s[s.index('static void qmi_result_error('):s.index('static void rmtfs_get_dev_error(')]
storage=(a.reference/'rmtfs/storage.c').read_text();primitives=storage[storage.index('ssize_t storage_pread('):storage.index('static int storage_populate_shadow_buf(',storage.index('ssize_t storage_pread('))]
mem=(a.reference/'rmtfs/sharedmem.c').read_text();memory=mem[mem.index('int64_t rmtfs_mem_alloc('):mem.index('void rmtfs_mem_close(')]
rfsa=(a.r11_reference/'drivers/uio/msm_sharedmem/sharedmem_qmi.c').read_text();getbuffer=rfsa[rfsa.index('static int get_buffer_for_client('):rfsa.index('static int sharedmem_qmi_connect_cb(')];structs=rfsa[rfsa.index('struct shared_addr_entry {'):rfsa.index('static struct qmi_handle')]
rfsa_ei_source=(a.r11_reference/'drivers/uio/msm_sharedmem/remote_filesystem_access_v01.c').read_text()
rfsa_ei=rfsa_ei_source[rfsa_ei_source.index('struct elem_info rfsa_get_buff_addr_req_msg_v01_ei[] = {'):]
(out/'linux').mkdir(exist_ok=True);(out/'linux/qrtr.h').write_text('#pragma once\n#include <stdint.h>\ntypedef uint32_t __le32;\nstruct sockaddr_qrtr{unsigned short sq_family;uint32_t sq_node,sq_port;};\n#define QRTR_PORT_CTRL 0xfffffffe\n');(out/'logging.h').write_text('#define LOGW(...) fprintf(stderr,__VA_ARGS__)\n')
c=r'''#include <stdio.h>
#include <stdlib.h>
#include <stdint.h>
#include <stdbool.h>
#include <string.h>
#include <errno.h>
#include <assert.h>
#include <unistd.h>
#include <inttypes.h>
#include "qmi_rmtfs.h"
typedef uint32_t u32; typedef uint64_t u64;
#define elem_info qmi_elem_info
#define is_array array_type
extern struct qmi_elem_info rmtfs_qmi_result_ei[];
#define get_qmi_response_type_v01_ei() rmtfs_qmi_result_ei
#include "remote_filesystem_access_v01.h"
#define QMI_RESULT_SUCCESS_V01 0
#define dbgprintf(...) ((void)0)
#define pr_debug(...) ((void)0)
#define pr_err(...) ((void)0)
#define SHARED_ADDR_ENTRY_NAME_MAX_LEN 10
#define MIN(a,b) ((a)<(b)?(a):(b))
#define STORAGE_MAX_SIZE (16*1024*1024)
#define SECTOR_SIZE 512
static int storage_read_only=1;
static char slot_suffix[3];
static uint8_t shared[0x200000],*images[4];
struct rmtfs_mem {uint64_t address,size;void*base;int fd;};
static struct rmtfs_mem region={.address=0x90001000,.size=sizeof(shared),.base=shared,.fd=-1},*rmem=&region;
struct rmtfd {unsigned id,node,dev_error;void*shadow_buf;size_t shadow_len;int fd;bool live;unsigned image;};
static struct rmtfd callers[10];static unsigned next_id=1;
static const char*paths[]={"/boot/modem_fs1","/boot/modem_fs2","/boot/modem_fsg","/boot/modem_fsc"};
static struct rmtfd*storage_open(unsigned node,const char*path,const char*slot){unsigned p;assert(node==0&&!*slot);for(p=0;p<4&&strcmp(paths[p],path);p++);if(p==4)return NULL;for(unsigned i=0;i<10;i++)if(callers[i].live&&callers[i].image==p)return &callers[i];assert(next_id<=10);struct rmtfd*f=&callers[next_id-1];*f=(struct rmtfd){.id=next_id++,.node=node,.shadow_buf=images[p],.shadow_len=1024,.fd=-1,.live=true,.image=p};return f;}
static struct rmtfd*storage_get(unsigned node,int id){for(unsigned i=0;i<10;i++)if(callers[i].live&&callers[i].id==id&&callers[i].node==node)return &callers[i];return NULL;}
static int storage_get_caller_id(struct rmtfd*f){return f->id;}
static void storage_close(struct rmtfd*f){assert(f);f->live=false;}
static uint8_t response[256];static unsigned response_len;
int qrtr_sendto(int fd,uint32_t node,uint32_t port,const void*b,unsigned n){assert(node==0&&port==9&&n<=sizeof(response));memcpy(response,b,n);response_len=n;return 0;}
'''+rfsa_ei+primitives+memory+handlers+r'''
struct list_head{struct list_head*next;};
#define list_for_each(p,h) for(p=(h)->next;p!=(h);p=p->next)
#define list_entry(p,t,m) ((t*)((char*)(p)-offsetof(t,m)))
#define down_read(p) ((void)0)
#define up_read(p) ((void)0)
static int sharedmem_list_lock;
'''+structs+r'''
struct msg_desc {unsigned msg_id;};static struct msg_desc rfsa_get_buffer_addr_resp_desc={.msg_id=0x23};static void*sharedmem_qmi_svc_handle;
static int qmi_send_resp_from_cb(void*,void*,void*,struct msg_desc*,void*,unsigned);
'''+getbuffer+r'''
static int qmi_send_resp_from_cb(void*h,void*c,void*r,struct msg_desc*d,void*body,unsigned n){
 _Static_assert(offsetof(struct rfsa_get_buff_addr_resp_msg_v01,resp)==offsetof(struct rmtfs_alloc_buf_resp,result),"layout");
 _Static_assert(offsetof(struct rfsa_get_buff_addr_resp_msg_v01,address_valid)==offsetof(struct rmtfs_alloc_buf_resp,buff_address_valid),"layout");
 _Static_assert(offsetof(struct rfsa_get_buff_addr_resp_msg_v01,address)==offsetof(struct rmtfs_alloc_buf_resp,buff_address),"layout");
 DEFINE_QRTR_PACKET(pkt,256);assert(d->msg_id==0x23);int e=qmi_encode_message(&pkt,QMI_RESPONSE,0x23,85,body,rfsa_get_buff_addr_resp_msg_v01_ei);assert(e>0);memcpy(response,pkt.data,pkt.data_len);response_len=pkt.data_len;return 0;}
static uint32_t crc(const uint8_t*b,size_t n){uint32_t c=~0u;while(n--){c^=*b++;for(unsigned i=0;i<8;i++)c=(c>>1)^((c&1)?0xedb88320:0);}return~c;}
static void print(const char*label,const struct qrtr_packet*p){printf("%s ",label);for(unsigned i=0;i<p->data_len;i++)printf("%02x",((uint8_t*)p->data)[i]);printf(" ");for(unsigned i=0;i<response_len;i++)printf("%02x",response[i]);printf(" %08x %08x\n",crc(shared,sizeof(shared)),crc(images[0],1024));}
static void run(unsigned id,unsigned txn,const void*req,const struct qmi_elem_info*ei,const char*label){fprintf(stderr,"running %s\n",label);DEFINE_QRTR_PACKET(pkt,4096);if(id==1){const char*path=((const struct rmtfs_open_req*)req)->path;unsigned n=strlen(path);uint8_t*b=pkt.data;assert(n<256);b[0]=0;b[1]=txn;b[2]=txn>>8;b[3]=1;b[4]=0;b[5]=n+3;b[6]=(n+3)>>8;b[7]=1;b[8]=n;b[9]=n>>8;memcpy(b+10,path,n);pkt.data_len=10+n;}else{assert(qmi_encode_message(&pkt,QMI_REQUEST,id,txn,req,ei)>0);}pkt.node=0;pkt.port=9;response_len=0;switch(id){case1:rmtfs_open(7,&pkt);break;case2:rmtfs_close(7,&pkt);break;case3:rmtfs_iovec(7,&pkt);break;case4:rmtfs_alloc_buf(7,&pkt);break;default:abort();}assert(response_len);print(label,&pkt);}
int main(void){memset(shared,0xaa,sizeof(shared));for(unsigned p=0;p<4;p++){images[p]=malloc(1024);for(unsigned i=0;i<1024;i++)images[p][i]=(i+p)%251;}
 struct rmtfs_open_req op={0};for(unsigned p=0;p<4;p++){strcpy(op.path,paths[p]);run(1,p+1,&op,rmtfs_open_req_ei,"OPEN");}strcpy(op.path,paths[0]);run(1,5,&op,rmtfs_open_req_ei,"OPEN_SAME");
 struct rmtfs_alloc_buf_req al={.caller_id=1,.buff_size=4096};run(4,6,&al,rmtfs_alloc_buf_req_ei,"ALLOC");
 struct rmtfs_iovec_req io={.caller_id=1,.direction=0,.iovec_len=1,.iovec={{0,0x90001000,2}},.is_force_sync=0};run(3,7,&io,rmtfs_iovec_req_ei,"READ");
 memset(shared+4096,0x73,512);io.direction=1;io.iovec[0]=(struct rmtfs_iovec_entry){1,0x90002000,1};io.is_force_sync=1;run(3,8,&io,rmtfs_iovec_req_ei,"WRITE");
 io.direction=0;io.iovec_len=2;io.iovec[0]=(struct rmtfs_iovec_entry){1,0x90003000,1};io.iovec[1]=(struct rmtfs_iovec_entry){3,0x90004000,1};run(3,9,&io,rmtfs_iovec_req_ei,"READ_CHANGED_EOF");
 io.iovec_len=255;for(unsigned i=0;i<255;i++)io.iovec[i]=(struct rmtfs_iovec_entry){i%2,0x90001000+i*512,1};run(3,10,&io,rmtfs_iovec_req_ei,"READ_MAX255");
 struct rmtfs_close_req cl={.caller_id=1};run(2,11,&cl,rmtfs_close_req_ei,"CLOSE");strcpy(op.path,"/unmapped");run(1,12,&op,rmtfs_open_req_ei,"UNAVAILABLE");strcpy(op.path,paths[0]);run(1,13,&op,rmtfs_open_req_ei,"REOPEN");
 struct shared_addr_list entry={.entry={.id=1,.address=0x90001000,.size=sizeof(shared)}};list.node.next=&entry.node;entry.node.next=&list.node;struct rfsa_get_buff_addr_req_msg_v01 rq={.client_id=1,.size=4096};response_len=0;assert(sharedmem_qmi_get_buffer(NULL,NULL,&rq)==0);DEFINE_QRTR_PACKET(pkt,256);_Static_assert(offsetof(struct rfsa_get_buff_addr_req_msg_v01,size)==offsetof(struct rmtfs_alloc_buf_req,buff_size),"request layout");assert(qmi_encode_message(&pkt,QMI_REQUEST,0x23,85,&rq,rfsa_get_buff_addr_req_msg_v01_ei)>0);print("RFSA",&pkt);
 puts("Actual RMTFS1..4 + storage/read-only/memory primitives and actual R11 RFSA body PASS;synthetic RAM/IDs/list/lock/socket only;RFSA uses actual R11 EI with field/type-name adapter to actual libqrtr codec.");}
'''
c=c.replace('case1:','case 1:').replace('case2:','case 2:').replace('case3:','case 3:').replace('case4:','case 4:')
(out/'oracle.c').write_text(c)
subprocess.run(['cc','-std=gnu11','-w','-I'+str(out),'-I'+str((a.reference/'qrtr/include').resolve()),'-I'+str((a.reference/'rmtfs').resolve()),'-I'+str((a.r11_reference/'drivers/uio/msm_sharedmem').resolve()),str(out/'oracle.c'),str((a.reference/'qrtr/lib/qmi.c').resolve()),str((a.reference/'rmtfs/qmi_rmtfs.c').resolve()),'-o',str(out/'oracle')],check=True)
v=subprocess.check_output([str(out/'oracle')],text=True);(out/'vectors.txt').write_text(v);print(v)
(out/'Cargo.toml').write_text('[package]\nname="rmtfs-source-check"\nversion="0.0.0"\nedition="2024"\n[workspace]\n[dependencies]\nqcom-rmtfs={path='+json.dumps(str(root/'driver/qcom-rmtfs'))+'}\nwcn3990={path='+json.dumps(str(root/'driver/wcn3990'))+'}\n[lib]\npath="lib.rs"\n')
(out/'lib.rs').write_text('#![no_std]\nextern crate alloc;#[cfg(test)]extern crate std;\n#[cfg(test)]#[path='+json.dumps(str(root/'driver/qcom-rmtfs/fixtures/source_compare.rs'))+']mod compare;\n')
env=dict(os.environ);env['RMTFS_VECTORS']=str(out/'vectors.txt');subprocess.run(['cargo','test','--manifest-path',str(out/'Cargo.toml'),'--target-dir',str(out/'cargo')],env=env,check=True)
