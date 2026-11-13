#!/usr/bin/env python3
"""Qualify candidate generic executor with explicit legacy fixture and genuine RAM provider."""
import argparse,json,os,re,subprocess
from pathlib import Path
p=argparse.ArgumentParser();p.add_argument('--executor',type=Path,required=True);p.add_argument('--asset',type=Path,required=True);p.add_argument('--out',type=Path,required=True);a=p.parse_args();r=Path(__file__).resolve().parents[3];out=a.out.resolve();out.mkdir(parents=True,exist_ok=True)
w=out/'wcn';w.mkdir(exist_ok=True)
s=(r/'driver/wcn3990/src/lib.rs').read_text()
s=re.sub(r'(?m)^(pub )?mod (\w+);',lambda m:'#[path='+json.dumps(str(r/'driver/wcn3990/src'/(m[2]+'.rs')))+']'+m[0],s)
s=s.replace('#[path='+json.dumps(str(r/'driver/wcn3990/src/discovery.rs'))+']pub mod discovery;','#[path='+json.dumps(str(w/'discovery.rs'))+']pub mod discovery;')
(w/'lib.rs').write_text(s);(w/'discovery.rs').write_text((r/'driver/wcn3990/src/discovery.rs').read_text().replace('#[path="discovery_tftp.rs"]','#[path='+json.dumps(str(a.executor.resolve()))+']'))
(w/'Cargo.toml').write_text('[package]\nname="wcn3990"\nversion="0.1.0"\nedition="2024"\n[dependencies]\nsha2={version="=0.10.9",default-features=false}\n[lib]\npath="lib.rs"\n')
q=out/'rmtfs';q.mkdir(exist_ok=True);(q/'Cargo.toml').write_text('[package]\nname="qcom-rmtfs"\nversion="0.1.0"\nedition="2024"\n[dependencies]\nwcn3990={path="../wcn"}\n[lib]\npath='+json.dumps(str(r/'driver/qcom-rmtfs/src/lib.rs'))+'\n')
fixture=(r/'driver/wcn3990/fixtures/tftp_boot_tests.rs').read_text().replace('FirmwareDiscovery<Input>','FirmwareDiscovery<Input,NegativeFixture>').replace('FirmwareDiscovery::new(asset)','FirmwareDiscovery::new(asset,NegativeFixture::new())')
fixture=fixture.replace('fn run(b: &mut FirmwareDiscovery<Input,NegativeFixture>,','fn run<F:crate::file_service::Services>(b: &mut FirmwareDiscovery<Input,F>,')
# The old single-intent fixture omitted a required peer ACK to APPS intent
# requests. Model a legitimate refusal (ACK0), plus two reusable peer intents,
# so a deliberately withheld completion does not block unrelated sends.
fixture=fixture.replace('let mut i = cmd(5, 7, 1);','let mut i = cmd(5, 7, 2);').replace('i.extend(55u32.to_le_bytes());','i.extend(55u32.to_le_bytes());i.extend(8192u32.to_le_bytes());i.extend(56u32.to_le_bytes());')
fixture=fixture.replace('        if h.command == 9 {','        if h.command == 7 {self.inject(cmd(8,7,0));}\n        if h.command == 9 {')
fixture=fixture.replace('            self.inject(cmd(14, 7, h.value));','''            let n=u32::from_le_bytes(bytes[8..12].try_into().unwrap())as usize;let is_rfsa=qrtr::Packet::parse(&bytes[16..16+n]).is_ok_and(|p|p.kind==1&&p.source.port==69);let done=cmd(14,7,h.value);if self.hold_rfsa_completion&&is_rfsa{self.withheld.push(done)}else{self.inject(done)}''')
fixture=fixture.replace('    rmtfs_open: bool,','    rmtfs_open: bool,\n    real_files:bool,\n    hold_rfsa_completion:bool,\n    withheld:Vec<Vec<u8>>,\n    rfsa_answered:bool,\n    block_rfsa_ad:bool,\n    ram:Vec<u8>,').replace('            rmtfs_open: false,','            rmtfs_open: false,\n            real_files:false,hold_rfsa_completion:false,withheld:vec![],rfsa_answered:false,block_rfsa_ad:false,ram:vec![0;0x200000],')
fixture=fixture.replace('                if words[1] == 14 {','''                if words[1] == 28 {assert_eq!(words,vec![4,28,257,1,69]);if self.real_files{let mut q=qmi::Builder::new(qmi::Kind::Request,1,0x23);q.field(1,&1u32.to_le_bytes())?;q.field(2,&4096u32.to_le_bytes())?;self.peer(packet(1,78,69,&q.finish()));}return Ok(());}
                if words[1] == 14 {''')
fixture=fixture.replace('''                    assert_eq!(p.body,rmtfs_negative::unavailable(&query.finish())?);
                    assert_eq!(qmi::Message::parse(p.body)?.status(),Err(Error::Remote{result:1,error:1}));''','''                    if self.real_files{qmi::Message::parse(p.body)?.status()?;assert_eq!(qmi::Message::parse(p.body)?.required(16)?,&1u32.to_le_bytes());}else{assert_eq!(p.body,rmtfs_negative::unavailable(&query.finish())?);assert_eq!(qmi::Message::parse(p.body)?.status(),Err(Error::Remote{result:1,error:1}));}''')
fixture=fixture.replace('''                if p.source.port == 67 {''','''                if p.source.port==69{assert!(self.real_files);qmi::Message::parse(p.body)?.status()?;assert_eq!(qmi::Message::parse(p.body)?.required(16)?,&0x90001000u64.to_le_bytes());self.rfsa_answered=true;return Ok(());}
                if p.source.port == 67 {''')
fixture=fixture.replace('''                if (self.block_rmtfs_ad&&ad)||''','''                if (self.block_rfsa_ad&&p.kind==4&&p.body.get(4..8)==Some(&28u32.to_le_bytes()))||(self.block_rmtfs_ad&&ad)||''')
fixture=fixture.replace('if self.block_rmtfs_ad || self.block_rmtfs_reply','if self.block_rfsa_ad || self.block_rmtfs_ad || self.block_rmtfs_reply')
# Legacy tests explicitly use an unavailable CPU fixture; production has no
# default or optional provider. Remove only superseded negative metadata fields.
fixture=re.sub(r'assert!\([^;]*rmtfs_query[^;]*;','',fixture)
fixture=fixture.replace('let q=o.rmtfs_query.unwrap();','').replace('assert!(q.sent);assert_eq!(q.unknown_hash,0);','')
fixture=re.sub(r'assert_eq!\(q\.(?:path|peer|transaction)[^;]*;','',fixture)
fixture=fixture.replace('assert!(q.sent);','').replace('assert_eq!(q.unknown_hash,0);','')
fixture='''use crate::file_service::{self as files,Services,Memory};
struct NegativeFixture{ledger:Option<rmtfs_negative::Ledger>,pending:Option<rmtfs_negative::Ticket>,active:Option<rmtfs_negative::Ticket>}
impl NegativeFixture{fn new()->Self{Self{ledger:None,pending:None,active:None}}}
impl Services for NegativeFixture{
 fn bind(&mut self,node:u32)->Result<()>{self.ledger=Some(rmtfs_negative::Ledger::new(node));Ok(())}
 fn receive(&mut self,local:u32,peer:qrtr::Address,b:&[u8])->Result<()>{if local!=68{return Err(Error::Unsupported)}self.pending=self.ledger.as_mut().unwrap().receive(peer,b)?;Ok(())}
 fn poll(&mut self,_:&mut impl Memory)->Result<Option<files::Reply>>{let Some(t)=self.pending.take()else{return Ok(None)};let(peer,bytes)=self.ledger.as_mut().unwrap().begin(t)?;let reply=files::Reply{ticket:files::Ticket{owner:1,serial:1},local:68,peer,bytes:bytes.to_vec()};self.active=Some(t);Ok(Some(reply))}
 fn sent(&mut self,t:files::Ticket)->Result<()>{if t!=(files::Ticket{owner:1,serial:1}){return Err(Error::Correlation)}self.ledger.as_mut().unwrap().sent(self.active.take().unwrap())}
 fn drained(&self)->bool{self.ledger.as_ref().is_some_and(|l|l.drained())&&self.pending.is_none()&&self.active.is_none()}
 fn quarantine(&mut self){if let Some(l)=&mut self.ledger{l.quarantine()}}
}
impl Memory for Pipe{fn begin(&mut self)->Result<()>{Ok(())}fn end(&mut self)->Result<()>{Ok(())}fn read(&mut self,o:usize,b:&mut[u8])->Result<()>{b.copy_from_slice(self.ram.get(o..o+b.len()).ok_or(Error::Range)?);Ok(())}fn write(&mut self,o:usize,b:&[u8])->Result<()>{self.ram.get_mut(o..o+b.len()).ok_or(Error::Range)?.copy_from_slice(b);Ok(())}}
'''+fixture
fixture+='''
fn genuine()->FirmwareDiscovery<Input,qcom_rmtfs::service::Service>{let bytes=std::fs::read(std::env::var("OEM_WLANMDSP").unwrap()).unwrap();let asset=Verified::verify(Input{bytes,reads:Arc::new(AtomicUsize::new(0))}).unwrap();let images=qcom_rmtfs::image::Images::new(core::array::from_fn(|n|vec![(n+1)as u8;512])).unwrap();let service=qcom_rmtfs::service::Service::new(qcom_rmtfs::plan::Geometry::new(0x90001000).unwrap(),images).unwrap();FirmwareDiscovery::new(asset,service).unwrap()}
#[test]fn genuine_open_rfsa_and_tftp_then_actual45_required(){let mut b=genuine();let mut p=Pipe::new(true);p.real_files=true;p.rmtfs_open=true;assert_eq!(run(&mut b,&mut p).unwrap().unwrap().service,0x45);let o=b.firmware_observed();assert!(p.rmtfs_answered&&p.rfsa_answered&&o.rmtfs_advertised&&o.rfsa_advertised);assert_eq!((o.rmtfs_requests,o.rmtfs_sent,o.rfsa_requests,o.rfsa_sent),(1,1,1,1));}
#[test]fn genuine_provider_no45_never_ready(){let mut b=genuine();let mut p=Pipe::new(false);p.announce=false;p.real_files=true;p.rmtfs_open=true;assert!(run(&mut b,&mut p).unwrap().is_none());assert!(p.rmtfs_answered&&p.rfsa_answered);assert_eq!(b.state(),discovery::State::Looking);}
#[test]fn actual_rfsa_advertisement_receipt_required(){let mut b=genuine();let mut p=Pipe::new(true);p.real_files=true;p.rmtfs_open=true;p.block_rfsa_ad=true;b.begin().unwrap();for _ in 0..300{assert!(b.poll(&mut p).unwrap().is_none())}assert!(!b.firmware_observed().rfsa_advertised);p.block_rfsa_ad=false;let mut ready=false;for _ in 0..20000{if b.poll(&mut p).unwrap().is_some(){ready=true;break}}assert!(ready&&p.rfsa_answered);}
#[test]fn actual_final_glink_completion_required_after45(){let mut b=genuine();let mut p=Pipe::new(true);p.real_files=true;p.rmtfs_open=true;p.hold_rfsa_completion=true;assert!(run(&mut b,&mut p).unwrap().is_none());assert!(p.rfsa_answered&&b.observed().wlfw.is_some()&&!p.withheld.is_empty());let completions=core::mem::take(&mut p.withheld);p.hold_rfsa_completion=false;for frame in completions{p.inject(frame)}let mut ready=false;for _ in 0..20000{if b.poll(&mut p).unwrap().is_some(){ready=true;break}}assert!(ready);}
'''
(out/'fixture.rs').write_text(fixture)
(out/'Cargo.toml').write_text('[package]\nname="files-discovery-check"\nversion="0.0.0"\nedition="2024"\n[workspace]\n[dependencies]\nprotocol={package="wcn3990",path="wcn"}\nqcom-rmtfs={path="rmtfs"}\n[lib]\npath="lib.rs"\n')
(out/'lib.rs').write_text('#![no_std]\nextern crate alloc;pub use protocol::*;\n#[cfg(test)]extern crate std;\n#[cfg(test)]#[path="fixture.rs"]mod tests;\n')
env=dict(os.environ,OEM_WLANMDSP=str(a.asset.resolve()));subprocess.run(['cargo','test','--manifest-path',str(out/'Cargo.toml'),'--target-dir',str(out/'cargo')],check=True,env=env)
subprocess.run(['cargo','check','--manifest-path',str(out/'Cargo.toml'),'--target-dir',str(out/'cargo'),'--target','aarch64-unknown-none-softfloat'],check=True)
print('Actual candidate generic executor +actual genuine RAM provider; real immutable OEM asset; modeled FIFO/Q6/NC-memory boundaries. No hardware operation.')
