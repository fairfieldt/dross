#!/usr/bin/env python3
"""Run pinned RMTFS OPEN + QMI codec against a denied storage boundary only.

This oracle neither advertises a service nor reads any partition or shared RAM.
It does not establish that the remote currently waits for RMTFS.
"""
import argparse, hashlib, json, subprocess, os
from pathlib import Path
p=argparse.ArgumentParser();p.add_argument('--reference',type=Path,required=True);p.add_argument('--out',type=Path,required=True);a=p.parse_args()
root=Path(__file__).resolve().parents[3];out=a.out.resolve();out.mkdir(parents=True,exist_ok=True)
for pin in json.loads((root/'driver/wcn3990/RMTFS-UPSTREAM.json').read_text()):
 b=(a.reference/pin['path']).read_bytes();assert len(b)==pin['bytes'] and hashlib.sha256(b).hexdigest()==pin['sha256'],pin['path']
s=(a.reference/'rmtfs/rmtfs.c').read_text()
error=s[s.index('static void qmi_result_error('):s.index('static void rmtfs_close(')]
(out/'linux').mkdir(exist_ok=True);(out/'linux/qrtr.h').write_text('#pragma once\n#include <stdint.h>\ntypedef uint32_t __le32;\nstruct sockaddr_qrtr {unsigned short sq_family; uint32_t sq_node,sq_port;};\n#define QRTR_PORT_CTRL 0xfffffffe\n')
(out/'logging.h').write_text('#define LOGW(...) fprintf(stderr,__VA_ARGS__)\n')
c=r'''#include <stdio.h>
#include <stdlib.h>
#include <stdint.h>
#include <stdbool.h>
#include <string.h>
#include <errno.h>
#include <assert.h>
#include "qmi_rmtfs.h"
struct rmtfd;
static unsigned opens,sends;
static uint16_t expected_txn;
static const char *expected_path;
static char slot_suffix[3];
static struct rmtfd *storage_open(unsigned node,const char *path,const char *slot){assert(node==0);assert(strcmp(path,expected_path)==0);assert(!*slot);opens++;return NULL;}
static int storage_get_caller_id(struct rmtfd *f){abort();}
#define dbgprintf(...) ((void)0)
int qrtr_sendto(int fd,uint32_t node,uint32_t port,const void *raw,unsigned n){
 assert(fd==7&&node==0&&port==8);const uint8_t*b=raw;
 assert(n==14&&b[0]==2&&b[1]==(expected_txn&255)&&b[2]==(expected_txn>>8)&&b[3]==1&&b[4]==0&&b[5]==7&&b[6]==0);
 assert(b[7]==2&&b[8]==4&&b[9]==0&&b[10]==1&&b[11]==0&&b[12]==1&&b[13]==0);
 sends++;printf("%s/%u ",expected_path,expected_txn);for(unsigned i=0;i<n;i++)printf("%02x",b[i]);puts("");return 0;
}
'''+error+r'''
static void run(const char *path,uint16_t txn){
 DEFINE_QRTR_PACKET(pkt,512);uint8_t*b=pkt.data;size_t n=strlen(path),body=n+3;
 memset(b,0,512);b[1]=txn;b[2]=txn>>8;b[3]=1;b[5]=body;b[6]=body>>8;b[7]=1;b[8]=n;b[9]=n>>8;memcpy(b+10,path,n);
 pkt.data_len=body+7;pkt.node=0;pkt.port=8;expected_path=path;expected_txn=txn;
 unsigned before=opens;rmtfs_open(7,&pkt);assert(opens==before+1);
}
int main(void){
 const char*paths[]={"/boot/modem_fs1","/boot/modem_fs2","/boot/modem_fsg","/boot/modem_fsc","/boot/modem_fsg_oem_1","/boot/modem_fsg_oem_2","/unknown"};
 uint16_t txns[]={1,0x1234,0xffff};for(unsigned t=0;t<3;t++)for(unsigned i=0;i<7;i++)run(paths[i],txns[t]);assert(opens==21&&sends==21);
 puts("Actual RMTFS OPEN handler/full QMI codec:21 denied storage opens; no caller_id, allocation, partition, FIFO, SCM or physical operation.");
}
'''
(out/'oracle.c').write_text(c)
subprocess.run(['cc','-std=gnu11','-w','-I'+str(out),'-I'+str((a.reference/'qrtr/include').resolve()),'-I'+str((a.reference/'rmtfs').resolve()),str(out/'oracle.c'),str((a.reference/'qrtr/lib/qmi.c').resolve()),str((a.reference/'rmtfs/qmi_rmtfs.c').resolve()),'-o',str(out/'oracle')],check=True)
v=subprocess.check_output([str(out/'oracle')],text=True);print(v);(out/'vectors.txt').write_text(v)
(out/'Cargo.toml').write_text('[package]\nname="rmtfs-negative-check"\nversion="0.0.0"\nedition="2024"\n[workspace]\n[dependencies]\nwcn3990={path='+json.dumps(str(root/'driver/wcn3990'))+'}\n[lib]\npath="lib.rs"\n')
(out/'lib.rs').write_text('#![no_std]\nextern crate alloc;pub use wcn3990::*;\n#[cfg(test)]extern crate std;\n#[cfg(test)]#[path='+json.dumps(str(root/'driver/wcn3990/fixtures/rmtfs_negative_tests.rs'))+']mod custody;\n'+r'''#[cfg(test)]mod vectors {use super::*;#[test]fn all_actual_c_open_failures_match_registered_rust(){let v=std::fs::read_to_string(std::env::var("RMTFS_C_VECTORS").unwrap()).unwrap();let mut count=0;for line in v.lines().filter(|l|l.starts_with('/')){let(label,hex)=line.split_once(' ').unwrap();let(path,txn)=label.rsplit_once('/').unwrap();let txn:u16=txn.parse().unwrap();let mut q=qmi::Builder::new(qmi::Kind::Request,txn,1);q.field(1,path.as_bytes()).unwrap();let bytes:alloc::vec::Vec<_>=hex.as_bytes().chunks_exact(2).map(|b|u8::from_str_radix(core::str::from_utf8(b).unwrap(),16).unwrap()).collect();assert_eq!(rmtfs_negative::unavailable(&q.finish()).unwrap(),bytes);count+=1;}assert_eq!(count,21);}}''')
env=dict(os.environ);env['RMTFS_C_VECTORS']=str(out/'vectors.txt')
subprocess.run(['cargo','test','--manifest-path',str(out/'Cargo.toml'),'--target-dir',str(out/'cargo')],env=env,check=True)
subprocess.run(['cargo','check','--manifest-path',str(out/'Cargo.toml'),'--target','aarch64-unknown-none-softfloat','--target-dir',str(out/'a64')],check=True)
