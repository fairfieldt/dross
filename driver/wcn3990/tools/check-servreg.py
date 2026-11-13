#!/usr/bin/env python3
"""Execute the actual pinned PD handler and QMI codec; compare fixed Rust replies.

This source-only tool neither publishes a service nor accesses the handset.
"""
import argparse, hashlib, json, os, re, subprocess
from pathlib import Path
p=argparse.ArgumentParser()
p.add_argument('--reference',type=Path,required=True)
p.add_argument('--oem-json',type=Path,required=True)
p.add_argument('--out',type=Path,required=True)
p.add_argument('--all-oem-json',type=Path,help='Compare observed policy lookup against every exact OEM JSON map')
a=p.parse_args();root=Path(__file__).resolve().parents[3];out=a.out.resolve();out.mkdir(parents=True,exist_ok=True)
refs=json.loads((root/'driver/wcn3990/SERVREG-UPSTREAM.json').read_text())
for r in refs:
 b=(a.reference/r['path']).read_bytes();assert len(b)==r['bytes'] and hashlib.sha256(b).hexdigest()==r['sha256'],r['path']
b=a.oem_json.read_bytes();assert len(b)==713 and hashlib.sha256(b).hexdigest()=='e75d94b61df3e86c5b3f7a976d93f726cb85f2b897a8ea80a0924b9bb9c1a3bf'
j=json.loads(b);assert j['sr_domain']==dict(soc='msm',domain='modem',subdomain='wlan_pd',qmi_instance_id=180)
for name in ['kernel/elf_loader','tms/servreg','wlan/fw']:
 assert any(f"{s['provider']}/{s['service']}"==name and s['service_data_valid']==0 and s['service_data']==0 for s in j['sr_service'])
# Use actual library declarations and codec; only the unused Linux sockaddr
# declaration and logging output are portable host boundary definitions.
(out/'linux').mkdir(exist_ok=True);(out/'linux/qrtr.h').write_text('#pragma once\n#include <stdint.h>\ntypedef uint32_t __le32;\nstruct sockaddr_qrtr {unsigned short sq_family; uint32_t sq_node,sq_port;};\n#define QRTR_PORT_CTRL 0xfffffffe\n')
(out/'logging.h').write_text('#define LOGW(...) fprintf(stderr, __VA_ARGS__)\n')
s=(a.reference/'pd-mapper/pd-mapper.c').read_text();start=s.index('static void handle_get_domain_list(');end=s.index('\nstatic int pd_load_map',start);handler=s[start:end]
lib=(a.reference/'qrtr/lib/qrtr.c').read_text();first=lib.index('int qrtr_new_server(');last=lib.index('\nint qrtr_remove_server',first);publish=lib[first:last]
c=r'''#include <stdio.h>
#include <stdlib.h>
#include <stdint.h>
#include <stdbool.h>
#include <string.h>
#include <errno.h>
#include <assert.h>
#include "servreg_loc.h"
struct pd_map { const char *service,*domain; int instance; };
static struct pd_map maps[]={{"kernel/elf_loader","msm/modem/wlan_pd",180},{"wlan/fw","msm/modem/wlan_pd",180},{"tms/servreg","msm/modem/wlan_pd",180},{0}};
static struct pd_map *pd_maps=maps;
static unsigned sends;static uint8_t wire[256];static unsigned wire_len;
int qrtr_sendto(int sock,uint32_t node,uint32_t port,const void*bytes,unsigned len){assert(len<=256);if(sock==8){assert(node==1&&port==QRTR_PORT_CTRL);const struct qrtr_ctrl_pkt*c=bytes;assert(c->cmd==4&&c->server.service==64&&c->server.instance==257);puts("actual qrtr_new_server service64/version257/instance0 => raw0x101 PASS");return 0;}assert(sock==7&&node==0&&port==4);memcpy(wire,bytes,len);wire_len=len;sends++;return 0;}
''' + '#define cpu_to_le32(x) (x)\nstatic int qrtr_getname(int sock,struct sockaddr_qrtr*sq){assert(sock==8);sq->sq_node=1;sq->sq_port=67;return 0;}\n' + publish + handler+r'''
static void run(const char*name,int offset){
 DEFINE_QRTR_PACKET(pkt,512);uint8_t *b=pkt.data;unsigned n=strlen(name),body=3+n+(offset>=0?7:0);b[0]=0;b[1]=strcmp(name,"tms/pddump_disabled")==0?1:0x34;b[2]=strcmp(name,"tms/pddump_disabled")==0?0:0x12;b[3]=33;b[4]=0;b[5]=body;b[6]=body>>8;b[7]=1;b[8]=n;b[9]=0;memcpy(b+10,name,n);if(offset>=0){b[10+n]=16;b[11+n]=4;b[12+n]=0;uint32_t o=offset;memcpy(b+13+n,&o,4);}pkt.data_len=body+7;pkt.node=0;pkt.port=4;
 handle_get_domain_list(7,&pkt);assert(sends>0);printf("%s/%d ",name,offset);for(unsigned i=0;i<wire_len;i++)printf("%02x",wire[i]);puts("");
}
int main(void){run("kernel/elf_loader",-1);run("wlan/fw",-1);run("tms/servreg",-1);run("unknown/service",-1);run("kernel/elf_loader",1);assert(sends==5);assert(qrtr_new_server(8,64,257,0)==0);puts("actual handle_get_domain_list + full qmi_encode/decode_message PASS; only socket send instrumented");}
'''
if a.all_oem_json:
 inventory=[]; entries=[]
 for pin in json.loads((root/'driver/wcn3990/SERVREG-OEM.json').read_text()):
  path=a.all_oem_json/pin['path']; raw=path.read_bytes(); assert len(raw)==pin['bytes'] and hashlib.sha256(raw).hexdigest()==pin['sha256'],path.name
  record=json.loads(raw); domain=record['sr_domain']; full='/'.join(domain[k] for k in ['soc','domain','subdomain'])
  inventory.append(dict(path=path.name,bytes=len(raw),sha256=hashlib.sha256(raw).hexdigest()))
  for service in record['sr_service']:
   name=service['provider']+'/'+service['service']; assert name!='tms/pddump_disabled'
   entries.append('{'+json.dumps(name)+','+json.dumps(full)+','+str(domain['qmi_instance_id'])+'}')
 assert len(inventory)==7
 declaration='static struct pd_map all_maps[]={'+','.join(entries)+',{0}};'
 c=c.replace('static unsigned sends;',declaration+'\nstatic unsigned sends;')
 c=c.replace('assert(sends==5);','assert(sends==5);pd_maps=all_maps;run("tms/pddump_disabled",-1);assert(sends==6);')
 (out/'all-oem-maps.json').write_text(json.dumps(inventory,indent=2)+'\n')
(out/'oracle.c').write_text(c)
subprocess.run(['cc','-std=gnu11','-w','-I'+str(out),'-I'+str((a.reference/'qrtr/include').resolve()),'-I'+str((a.reference/'pd-mapper').resolve()),str(out/'oracle.c'),str((a.reference/'qrtr/lib/qmi.c').resolve()),str((a.reference/'pd-mapper/servreg_loc.c').resolve()),'-o',str(out/'oracle')],check=True)
v=subprocess.check_output([str(out/'oracle')],text=True);(out/'vectors.txt').write_text(v);print(v)
(out/'Cargo.toml').write_text('[package]\nname="servreg-check"\nversion="0.0.0"\nedition="2024"\n[workspace]\n[dependencies]\nwcn3990={path='+json.dumps(str(root/'driver/wcn3990'))+'}\n[lib]\npath="lib.rs"\n')
(out/'lib.rs').write_text('#![no_std]\nextern crate alloc;\npub use wcn3990::{Error,Result,qmi,qrtr,servreg};\n#[cfg(test)]extern crate std;\n#[cfg(test)]mod tests{\n'+r'''
 use super::*;
 fn request(name:&[u8],offset:Option<u32>)->alloc::vec::Vec<u8>{let mut b=qmi::Builder::new(qmi::Kind::Request,0x1234,0x21);b.field(1,name).unwrap();if let Some(n)=offset{b.field(16,&n.to_le_bytes()).unwrap()}b.finish()}
 #[test]fn actual_c_codec_and_handler_vectors(){let v=std::fs::read_to_string(std::env::var("SERVREG_VECTORS").unwrap()).unwrap();let mut lines=v.lines();for(name,off)in[("kernel/elf_loader",None),("wlan/fw",None),("tms/servreg",None),("unknown/service",None),("kernel/elf_loader",Some(1))]{let l=lines.next().unwrap();let(_,hex)=l.split_once(' ').unwrap();let bytes:alloc::vec::Vec<_>=hex.as_bytes().chunks_exact(2).map(|x|u8::from_str_radix(core::str::from_utf8(x).unwrap(),16).unwrap()).collect();assert_eq!(servreg::domain_list(&request(name.as_bytes(),off)).unwrap(),bytes);}}
 #[test]fn malformed_uncorrelated_duplicate_and_overlong_requests_fail(){assert!(servreg::domain_list(&[0;6]).is_err());for name in [alloc::vec![],alloc::vec![b'a';256],alloc::vec![0]]{assert!(servreg::domain_list(&request(&name,None)).is_err())}let mut b=qmi::Builder::new(qmi::Kind::Indication,1,0x21);b.field(1,b"kernel/elf_loader").unwrap();assert_eq!(servreg::domain_list(&b.finish()),Err(Error::Correlation));let mut b=qmi::Builder::new(qmi::Kind::Request,1,0x21);b.field(1,b"kernel/elf_loader").unwrap();b.field(16,&[0]).unwrap();assert_eq!(servreg::domain_list(&b.finish()),Err(Error::Length));let mut b=request(b"kernel/elf_loader",None);let fields=b[7..].to_vec();b.extend_from_slice(&fields);let n=(b.len()-7)as u16;b[5..7].copy_from_slice(&n.to_le_bytes());assert_eq!(servreg::domain_list(&b),Err(Error::Duplicate));}
 #[test]fn mapping_has_no_state_or_readiness_claim(){let b=servreg::domain_list(&request(b"kernel/elf_loader",None)).unwrap();let m=qmi::Message::parse(&b).unwrap();assert_eq!(m.transaction,0x1234);m.status().unwrap();assert_eq!(m.required(16).unwrap(),&[1,0]);assert_eq!(m.required(17).unwrap(),&[1,0]);let d=m.required(18).unwrap();assert_eq!(d[0],1);assert_eq!(d[1]as usize,servreg::DOMAIN.len());assert_eq!(&d[2..2+servreg::DOMAIN.len()],servreg::DOMAIN);assert_eq!(servreg::RAW_INSTANCE,u32::from(servreg::VERSION));assert_eq!(d.len(),2+servreg::DOMAIN.len()+9);}
}
''')
if a.all_oem_json:
 with (out/'lib.rs').open('a') as f:
  f.write(r'''#[cfg(test)]mod all_maps_policy { use super::*; #[test]fn observed_policy_empty_response_matches_all_seven_oem_maps(){let text=std::fs::read_to_string(std::env::var("SERVREG_VECTORS").unwrap()).unwrap();let line=text.lines().find(|l|l.starts_with("tms/pddump_disabled/")).unwrap();let hex=line.split_once(' ').unwrap().1;let bytes:alloc::vec::Vec<_>=hex.as_bytes().chunks_exact(2).map(|b|u8::from_str_radix(core::str::from_utf8(b).unwrap(),16).unwrap()).collect();let mut q=qmi::Builder::new(qmi::Kind::Request,1,0x21);q.field(1,b"tms/pddump_disabled").unwrap();assert_eq!(servreg::domain_list(&q.finish()).unwrap(),bytes);}}
''')
with (out/'lib.rs').open('a') as f:f.write('#[cfg(test)]#[path='+json.dumps(str(root/'driver/wcn3990/fixtures/servreg_custody_tests.rs'))+']mod custody_tests;\n')
env=dict(os.environ);env['SERVREG_VECTORS']=str(out/'vectors.txt')
subprocess.run(['cargo','test','--manifest-path',str(out/'Cargo.toml'),'--target-dir',str(out/'cargo')],check=True,env=env)
subprocess.run(['cargo','check','--manifest-path',str(out/'Cargo.toml'),'--target','aarch64-unknown-none-softfloat','--target-dir',str(out/'a64')],check=True)
print('Actual registered fixed locator metadata/custody; no physical advertisement/PD-UP/MSS mutation/WLFW readiness claim.')
