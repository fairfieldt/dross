#!/usr/bin/env python3
"""Run actual tqftp writer/ACK bodies with a five-byte RAM write boundary.

No writable service is registered. This qualifies write-before-ACK semantics
for a separately reviewed fixed server_check follow-up after real observation.
"""
import argparse,hashlib,json,re,subprocess
from pathlib import Path
p=argparse.ArgumentParser();p.add_argument('--reference',type=Path,required=True);p.add_argument('--out',type=Path,required=True);a=p.parse_args();root=Path(__file__).resolve().parents[3];out=a.out.resolve();out.mkdir(parents=True,exist_ok=True)
s=(a.reference/'tqftpserv.c').read_bytes();pin=next(r for r in json.loads((root/'driver/wcn3990/TFTP-UPSTREAM.json').read_text())if r['path']=='tqftpserv.c');assert len(s)==pin['bytes'] and hashlib.sha256(s).hexdigest()==pin['sha256'];s=s.decode()
def function(name):
 m=re.search(r'static [^;{}\n]+\b'+name+r'\([^;{}]*\)\s*\{',s);assert m,name;start=m.start();end=s.index('{',start)+1;depth=1
 while depth:depth+=(s[end]=='{')-(s[end]=='}');end+=1
 return s[start:end]
c=r'''#include <stdint.h>
#include <sys/types.h>
#include <sys/socket.h>
#include <arpa/inet.h>
#include <stdio.h>
#include <stdbool.h>
#include <string.h>
#include <errno.h>
#include <assert.h>
#define OP_ACK 4
#define OP_DATA 3
#define TFTP_ERROR_EBADOP 4
#define TFTP_ERROR_ENOSPACE 3
#define log_err(...) ((void)0)
struct sockaddr_qrtr {unsigned sq_node,sq_port;};
struct tftp_client{struct sockaddr_qrtr sq;int sock,fd;size_t blksize,wsize;uint8_t*blk_buf,*rw_buf;size_t blk_offset;uint16_t blk_expected;};
static uint8_t packet[9]={0,3,0,1,'h','e','l','l','o'};
static uint8_t committed[5];static size_t committed_bytes,rx_len;static unsigned acks,errors,writes,wrong_peer,fail_write;
static ssize_t receive_bytes(int sock,void*buf,size_t len,int flags,void*addr,socklen_t*size){assert(sock==7&&flags==0&&len>=rx_len&&*size==sizeof(struct sockaddr_qrtr));memcpy(buf,packet,rx_len);struct sockaddr_qrtr*sq=addr;sq->sq_node=wrong_peer?3:0;sq->sq_port=99;return rx_len;}
static ssize_t commit_bytes(int fd,const void*buf,size_t len){assert(fd==8&&len==5&&!memcmp(buf,"hello",5));writes++;if(fail_write){errno=ENOSPC;return -1;}memcpy(committed,buf,len);committed_bytes=len;return len;}
static ssize_t send_bytes(int sock,const void*buf,size_t len,int flags){assert(sock==7&&flags==0&&len==4);assert(committed_bytes==5&&!memcmp(committed,"hello",5));assert(!memcmp(buf,"\0\4\0\1",4));acks++;return len;}
static void tftp_send_error(int sock,int code,const char*msg){assert(sock==7&&msg);assert(code==4||code==3);errors++;}
#define recvfrom receive_bytes
#define write commit_bytes
#define send send_bytes
'''+function('tftp_send_ack')+'\n'+function('handle_writer')+r'''
int main(void){
 for(int scenario=0;scenario<5;scenario++){
  uint8_t blk[16]={0},ram[16]={0};struct tftp_client c={.sq={0,99},.sock=7,.fd=8,.blksize=8,.wsize=10,.blk_buf=blk,.rw_buf=ram,.blk_expected=1};
  acks=errors=writes=committed_bytes=0;rx_len=scenario==3?3:9;wrong_peer=scenario==1;fail_write=scenario==4;packet[3]=scenario==2?2:1;
  int result=handle_writer(&c);
  if(scenario==0){assert(result==0&&writes==1&&acks==1&&errors==0&&committed_bytes==5);}
  else{assert(result==-1&&acks==0);if(scenario==1)assert(writes==0&&errors==0);else if(scenario==4)assert(writes==1&&errors==1&&committed_bytes==0);else assert(writes==0&&errors==1);}
 }
 puts("5 actual tqftp handle_writer/tftp_send_ack scenarios PASS: RAM commit precedes ACK; wrong peer/block/short DATA/failed commit emit no ACK. No live writable service or firmware readiness claim.");
}
'''
(out/'oracle.c').write_text(c);subprocess.run(['cc','-std=c11','-Wall','-Wextra',str(out/'oracle.c'),'-o',str(out/'oracle')],check=True);print(subprocess.check_output([str(out/'oracle')],text=True))
