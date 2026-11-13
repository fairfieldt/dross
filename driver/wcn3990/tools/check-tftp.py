#!/usr/bin/env python3
"""Execute pinned tqftpserv option/OACK/DATA bodies beside Rust read plans."""
import argparse,hashlib,json,re,subprocess,os
from pathlib import Path
p=argparse.ArgumentParser();p.add_argument('--reference',type=Path,required=True);p.add_argument('--linux-reference',type=Path,required=True);p.add_argument('--out',type=Path,required=True);a=p.parse_args();root=Path(__file__).resolve().parents[3];out=a.out.resolve();out.mkdir(parents=True,exist_ok=True)
for r in json.loads((root/'driver/wcn3990/TFTP-UPSTREAM.json').read_text()):
 b=(a.reference/r['path']).read_bytes();assert len(b)==r['bytes'] and hashlib.sha256(b).hexdigest()==r['sha256'],r['path']
s=(a.reference/'tqftpserv.c').read_text()
def function(name,text=s):
 m=re.search(r'(?:static )?[^;{}\n]+\b'+name+r'\([^;{}]*\)\s*\{',text);assert m,name;start=m.start();end=text.index('{',start)+1;depth=1
 while depth:depth+=(text[end]=='{')-(text[end]=='}');end+=1
 return text[start:end]
c=r'''#include <sys/types.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <stdbool.h>
#include <errno.h>
#include <assert.h>
#define MIN_BLKSIZE 8
#define MAX_BLKSIZE 65464
#define MIN_WSIZE 1
#define MAX_WSIZE 65535
#define MAX_RSIZE (100*1024*1024)
#define MIN_TIMEOUTMS 1
#define MAX_TIMEOUTMS 255000
#define MIN_SEEK 0
#define OP_DATA 3
#define OP_OACK 6
#define TFTP_ERROR_UNDEF 0
#define log_err(...) ((void)0)
#define log_debug(...) ((void)0)
struct tftp_client{uint8_t*blk_buf;int fd,sock;size_t blksize;struct{unsigned sq_node,sq_port;}sq;};
static uint8_t wire[65536];static size_t wire_len;
static ssize_t send(int sock,const void*buf,size_t n,int flags){(void)sock;(void)flags;assert(n<=sizeof(wire));memcpy(wire,buf,n);wire_len=n;return n;}
static ssize_t pread(int fd,void*buf,size_t n,off_t offset){(void)fd;assert(offset>=0);size_t available=16-(size_t)offset;if(n>available)n=available;for(size_t i=0;i<n;i++)((uint8_t*)buf)[i]=offset+i;return n;}
static void tftp_send_error(int sock,int code,const char*text){(void)sock;(void)code;(void)text;assert(!"Unexpected error");}
'''
for name in ['parse_options','tftp_send_oack','tftp_send_data']:c+=function(name)+'\n'
ns=(a.linux_reference/'net/qrtr/ns.c').read_bytes();pin=next(x for x in json.loads((root/'driver/wcn3990/UPSTREAM.json').read_text())if x['path']=='net/qrtr/ns.c');assert len(ns)==pin['bytes']and hashlib.sha256(ns).hexdigest()==pin['sha256']
lib=(a.reference/'qrtr/lib/qrtr.c').read_text()
c+=r'''
#define cpu_to_le32(x) (x)
#define QRTR_TYPE_NEW_SERVER 4
#define QRTR_PORT_CTRL 0xfffffffe
#define trace_qrtr_ns_service_announce_new(...) ((void)0)
struct sockaddr{unsigned family;};struct sockaddr_qrtr{unsigned sq_family,sq_node,sq_port;};
struct qrtr_server{unsigned service,instance,node,port;};struct qrtr_ctrl_pkt{uint32_t cmd;struct{uint32_t service,instance,node,port;}server;};
struct msghdr{void*msg_name;size_t msg_namelen;};struct kvec{void*iov_base;size_t iov_len;};static struct{int sock;}qrtr_ns;
static int qrtr_getname(int sock,struct sockaddr_qrtr*sq){(void)sock;sq->sq_node=1;sq->sq_port=2;return 0;}
static int qrtr_sendto(int sock,uint32_t node,uint32_t port,const void*data,unsigned size){assert(node==1&&port==QRTR_PORT_CTRL);return send(sock,data,size,0)<0?-1:0;}
static int kernel_sendmsg(int sock,struct msghdr*msg,struct kvec*iv,int count,size_t bytes){(void)msg;assert(count==1&&bytes==20&&iv->iov_len==20);return send(sock,iv->iov_base,bytes,0);}
'''
c+=function('qrtr_new_server',lib)+'\n'+function('qrtr_publish',lib)+'\n'+function('service_announce_new',ns.decode())+'\n'
c+=r'''
static void vector(const char*name){printf("%s ",name);for(size_t i=0;i<wire_len;i++)printf("%02x",wire[i]);puts("");}
int main(void){
 size_t block=512,window=1,read_size=0;ssize_t total=-1;unsigned timeout=1000;off_t seek=-1;
 const char opts[]="blksize\0""7680\0timeoutms\0""1000\0tsize\0""0\0wsize\0""10\0rsize\0""52\0seek\0""0\0";
 assert(parse_options(opts,sizeof(opts)-1,&block,&total,&window,&timeout,&read_size,&seek)==0);
 assert(block==7680&&window==10&&timeout==1000&&total==0&&read_size==52&&seek==0);total=3035876;
 assert(tftp_send_oack(0,&block,(size_t*)&total,&window,&timeout,&read_size,&seek)>0);vector("oack");
 const char truncated[]="blksize\0""7680";assert(parse_options(truncated,sizeof(truncated)-1,&block,&total,&window,&timeout,&read_size,&seek)<0);
 const char zero[]="rsize\0""0\0";assert(parse_options(zero,sizeof(zero)-1,&block,&total,&window,&timeout,&read_size,&seek)<0);
 uint8_t buffer[16];struct tftp_client client={.blk_buf=buffer,.blksize=8};assert(tftp_send_data(&client,7,4,3)==7);vector("data");
 assert(qrtr_publish(0,4096,1,0)==0);struct qrtr_ctrl_pkt*local=(void*)wire;assert(local->cmd==4&&local->server.service==4096&&local->server.instance==1&&local->server.node==0&&local->server.port==0);
 struct qrtr_server srv={4096,1,1,2};struct sockaddr_qrtr remote={0,0,QRTR_PORT_CTRL};assert(service_announce_new(&remote,&srv)==20);vector("advertisement");
 puts("actual tqftpserv parse_options/OACK/DATA and QRTR publish/advertisement bodies PASS; sockets, file read and send effects instrumented");
}
'''
(out/'oracle.c').write_text(c);subprocess.run(['cc','-std=c11','-Wall','-Wextra',str(out/'oracle.c'),'-o',str(out/'oracle')],check=True)
vectors=subprocess.check_output([str(out/'oracle')],text=True);(out/'vectors.txt').write_text(vectors);print(vectors)
env=dict(os.environ);env['TFTP_C_VECTORS']=str(out/'vectors.txt');subprocess.run(['cargo','test','--locked','--manifest-path',str(root/'driver/wcn3990/Cargo.toml'),'--test','tftp','--target-dir',str(out/'cargo')],check=True,env=env,cwd=root)
print('Scope: fixed public wlanmdsp path/read-only plans; no server advertisement, QRTR writes, file transfer, MSS mutation or firmware authentication claim.')
