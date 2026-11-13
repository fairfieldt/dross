#!/usr/bin/env python3
"""Actual cold sequencing/PDT/PIO-gate source on recording host boundaries; no physical IO."""
import argparse,pathlib,json,hashlib,subprocess
p=argparse.ArgumentParser();p.add_argument('--out',type=pathlib.Path,required=True);a=p.parse_args();root=pathlib.Path(__file__).resolve().parents[3];out=a.out.resolve();out.mkdir(parents=True,exist_ok=True)
s=(root/'dross/kernel/src/platform/aarch64/qcom_touch.rs').read_text();g=(root/'dross/kernel/src/platform/aarch64/qcom_geni_power.rs').read_text()
def extract(text,needle):
 start=text.index(needle);at=text.index('{',start);depth=1;end=at+1
 while depth:depth+=(text[end]=='{')-(text[end]=='}');end+=1
 return text[start:end]
items=[extract(s,'pub(super) enum Stage {'),extract(s,'pub(super) struct Identity {'),extract(s,'trait ColdIo {'),extract(s,'fn ctl('),extract(s,'fn output('),extract(s,'fn initialize('),extract(s,'fn read_identity('),extract(s,'fn pio_read_allowed('),extract(s,'fn pio_write_allowed('),extract(s,'fn pad_write_allowed(')]
# Derive attributes belong to the actual types, unchanged in this harness.
items[0]='#[derive(Clone,Copy,Debug,PartialEq,Eq)]\n'+items[0];items[1]='#[derive(Clone,Copy,Debug,PartialEq,Eq)]\n'+items[1]
telemetry='#[derive(Clone,Copy,Debug,PartialEq,Eq)]\n'+extract(g,'pub(super) struct Telemetry {')
(out/'Cargo.toml').write_text(f'''[package]\nname="geni-cold-platform-host"\nversion="0.0.0"\nedition="2024"\n[workspace]\n[dependencies]\ndross-abi={{path={json.dumps(str(root/'dross/abi'))}}}\nqcom-platform={{path={json.dumps(str(root/'dross/user/qcom-platform'))}}}\nqcom-geni={{path={json.dumps(str(root/'driver/qcom-geni'))}}}\n''');(out/'src').mkdir(exist_ok=True)
pre='use dross_abi::Error;use qcom_geni::I2c;mod platform{use qcom_platform as common;'+telemetry+'}\nmod actual{use super::{platform,Error,I2c};\n'
model=r'''
#[derive(Clone,Debug,PartialEq,Eq)]enum Event{Idle,Source,Read(usize,u32),Write(usize,u32,u32),Delay(u64),Analog,Probe}
struct Model{pads:[[u32;3];5],events:Vec<Event>,ops:usize,fail:usize,after_write:bool,stuck:Option<(usize,u32)>,stage:Stage,configured:bool,clock:u32,sel:u32,idle:bool,drift:bool,sources:usize}
impl Model{fn new()->Self{Self{pads:[[1,0,0],[1,0,0],[0,0,0],[1,0,0],[0,0,0]],events:vec![],ops:0,fail:usize::MAX,after_write:false,stuck:None,stage:Stage::Pending,configured:false,clock:1,sel:0,idle:true,drift:false,sources:0}}
 fn event(&mut self,e:Event)->Result<(),Error>{self.events.push(e);let n=self.ops;self.ops+=1;if n==self.fail{Err(Error::TimedOut)}else{Ok(())}}
 fn writes(&self)->Vec<Event>{self.events.iter().filter(|e|matches!(e,Event::Write(..))).cloned().collect()}}
impl ColdIo for Model{
 fn stage(&mut self,s:Stage){self.stage=s}
 fn controller_idle(&mut self)->Result<(),Error>{self.event(Event::Idle)?;if self.idle{Ok(())}else{Err(Error::Busy)}}
 fn source(&mut self)->Result<platform::Telemetry,Error>{self.event(Event::Source)?;self.sources+=1;let b=qcom_platform::geni::PerformanceBank{configuration:self.clock,m:u32::from(self.drift&&self.sources>1),n:0};Ok(platform::Telemetry{selector:self.sel,serial_clock:if self.configured{0x21}else{0x11},banks:[b,b]})}
 fn read_pad(&mut self,p:usize,o:u32)->Result<u32,Error>{assert!(p<5&&[0,4,8].contains(&o));self.event(Event::Read(p,o))?;Ok(self.pads[p][o as usize/4])}
 fn write_pad(&mut self,p:usize,o:u32,v:u32)->Result<(),Error>{assert!(p<5&&[0,4].contains(&o));let failed=self.ops==self.fail;let r=self.event(Event::Write(p,o,v));if (!failed||self.after_write)&&self.stuck!=Some((p,o)){self.pads[p][o as usize/4]=v;}r}
 fn delay_us(&mut self,u:u64)->Result<(),Error>{assert!([10_000,100_000].contains(&u));self.event(Event::Delay(u))}
 fn analog(&mut self)->Result<(),Error>{self.event(Event::Analog)}
 fn probe(&mut self)->Result<Identity,Error>{self.event(Event::Probe)?;self.configured=true;Ok(Identity{descriptors:[[0;6];4],count:1,status:0x81,product:*b"S3320ABC"})}
}
#[test]fn actual_sequence_and_every_failure_stop_without_retry_or_rollback(){
 let mut good=Model::new();let(initial,id)=initialize(&mut good).unwrap();assert_eq!(initial,[[1,0,0],[1,0,0],[0,0,0],[1,0,0],[0,0,0]]);assert_eq!(id.product,*b"S3320ABC");assert_eq!(good.stage,Stage::Complete);
 assert_eq!(good.pads,[[4,0,0],[4,0,0],[0x200,2,0],[0x3c3,2,0],[0x1c3,0,0]]);
 assert_eq!(good.events.iter().filter_map(|e|if let Event::Delay(n)=e{Some(*n)}else{None}).collect::<Vec<_>>(),[10_000,10_000,10_000,10_000,100_000]);
 let writes=good.writes();assert_eq!(writes,[Event::Write(0,0,4),Event::Write(1,0,4),Event::Write(3,4,0),Event::Write(3,0,0x201),Event::Write(2,4,2),Event::Write(2,0,0x200),Event::Write(3,4,2),Event::Write(3,0,0x201),Event::Write(3,4,0),Event::Write(3,0,0x201),Event::Write(3,4,2),Event::Write(3,0,0x201),Event::Write(3,0,0x3c3),Event::Write(4,0,0x1c3)]);
 let analog=good.events.iter().position(|e|*e==Event::Analog).unwrap();let reset_low=good.events.iter().position(|e|*e==Event::Write(3,4,0)).unwrap();let vio=good.events.iter().position(|e|*e==Event::Write(2,4,2)).unwrap();assert!(reset_low<analog&&analog<vio);
 for after in [false,true]{for fail in 0..good.ops{let mut m=Model::new();m.fail=fail;m.after_write=after;assert!(initialize(&mut m).is_err(),"fault{fail}");assert_eq!(m.ops,fail+1);assert_ne!(m.stage,Stage::Complete);assert!(writes.starts_with(&m.writes()));}}
 for p in 0..5{for bit in [1,0x100]{let mut m=Model::new();m.pads[p][2]=bit;assert!(initialize(&mut m).is_err());assert!(m.writes().is_empty());assert!(!m.events.contains(&Event::Analog));}}
 for cfg in [0x101,0x1001,0x2001,0x3001,3]{let mut m=Model::new();m.clock=cfg;assert!(initialize(&mut m).is_err());assert!(m.writes().is_empty());}
 for sel in [1,8]{let mut m=Model::new();m.sel=sel;assert!(initialize(&mut m).is_err());assert!(m.writes().is_empty());}
 let mut m=Model::new();m.idle=false;assert!(initialize(&mut m).is_err());assert!(m.writes().is_empty());
 let mut m=Model::new();m.drift=true;assert!(initialize(&mut m).is_err());assert!(m.writes().is_empty());
 for stuck in [(0,0),(2,4)]{let mut m=Model::new();m.stuck=Some(stuck);assert!(initialize(&mut m).is_err());assert_ne!(m.stage,Stage::Complete);}
}
struct Bus{reads:Vec<u8>,writes:Vec<Vec<u8>>,descriptors:[[u8;6];4],status:u8,product:[u8;8]}
impl Bus{fn new()->Self{Self{reads:vec![],writes:vec![],descriptors:[[0,0,0,0,0,0x34],[0,2,3,0x13,1,1],[0;6],[0;6]],status:0x81,product:*b"S3320ABC"}}}
impl I2c for Bus{
 fn write(&mut self,a:u8,b:&[u8])->qcom_geni::Result<()>{assert_eq!(a,0x20);assert_eq!(b,[0xff,0]);self.writes.push(b.to_vec());Ok(())}
 fn write_read(&mut self,a:u8,b:&[u8],r:&mut[u8])->qcom_geni::Result<()>{assert_eq!(a,0x20);assert_eq!(b.len(),1);self.reads.push(b[0]);if let Some(i)=[0xe9,0xe3,0xdd,0xd7].iter().position(|v|v==&b[0]){r.copy_from_slice(&self.descriptors[i]);}else if b[0]==0x13 {r.copy_from_slice(&[self.status]);}else if b[0]==11 {r.copy_from_slice(&self.product);}else{panic!("unsupported register{:x}",b[0])}Ok(())}
}
#[test]fn actual_fixed_page0_reads_never_emit_control_or_arbitrary_address_writes(){
 let mut b=Bus::new();let id=read_identity(&mut b).unwrap();assert_eq!(id.count,3);assert_eq!(id.status,0x81);assert_eq!(id.product,*b"S3320ABC");assert_eq!(b.writes,[vec![0xff,0]]);assert_eq!(b.reads,[0xe9,0xe3,0xdd,0x13,11]);
 for status in [0x40,0x46,6,15]{let mut b=Bus::new();b.status=status;assert!(read_identity(&mut b).is_err());assert!(!b.reads.contains(&11));}
 for product in [[0;8],[0xff;8]]{let mut b=Bus::new();b.product=product;assert!(read_identity(&mut b).is_err());}
 let mut b=Bus::new();b.descriptors[0]=b.descriptors[1];assert!(read_identity(&mut b).is_err());assert!(!b.reads.contains(&0x13));
 let mut b=Bus::new();b.descriptors[1][5]=0;assert!(read_identity(&mut b).is_err());
 for (field,value) in [(0,0xf8),(3,0xff)]{let mut b=Bus::new();b.descriptors[1][field]=value;assert!(read_identity(&mut b).is_err());assert!(!b.reads.contains(&0x13));}
}
#[test]fn actual_native_pio_gate_excludes_dma_addresses_other_slaves_and_unbounded_lengths(){
 for stage in [Stage::Pending,Stage::Masked,Stage::Preflight,Stage::Analog,Stage::Pio,Stage::Complete]{for p in 0..6{for o in [0,4,8,12]{assert!(!pad_write_allowed(stage,p,o));}}}
 for stage in [Stage::BusPins,Stage::ResetLow,Stage::Vio,Stage::ResetPulse,Stage::ActivePins]{for p in 0..6{assert!(!pad_write_allowed(stage,p,8)&&!pad_write_allowed(stage,p,12));}}
 assert!(pad_write_allowed(Stage::BusPins,0,0)&&pad_write_allowed(Stage::BusPins,1,0));assert!(!pad_write_allowed(Stage::BusPins,2,0));
 assert!(pad_write_allowed(Stage::ResetPulse,3,4));assert!(!pad_write_allowed(Stage::ResetPulse,2,4));

 for o in [0xc30,0xc40,0xc44,0xd30,0xd40,0xd44,0xe18,0x258,0x900,0x8,0xffc]{assert!(!pio_write_allowed(o,0,1,6,None,None));}
 assert!(!pio_write_allowed(0x28,0x7f,1,6,None,None));assert!(pio_write_allowed(0x28,0x107f,1,6,Some(0x1000),None));assert!(!pio_write_allowed(0x28,0x207f,1,6,Some(0x1000),None));
 assert!(pio_write_allowed(0xe30,0x1f,1,6,None,Some(0x10)));assert!(!pio_write_allowed(0xe30,0xf,1,6,None,Some(0x10)));
 for a in 0..128{assert_eq!(pio_write_allowed(0x600,0x08000004|(a<<9),1,6,None,None),a==0x20);}
 for n in 0..512{assert_eq!(pio_write_allowed(0x270,n,1,6,None,None),[1,6,8].contains(&n));}
 assert!(pio_write_allowed(0x700,0xff,2,6,None,None));assert!(!pio_write_allowed(0x700,0x1ff,2,6,None,None));assert!(!pio_write_allowed(0x700,0xff,1,6,None,None));assert!(pio_write_allowed(0x700,0xe9,1,6,None,None));
 for o in 0..0x1000 {if pio_read_allowed(o){assert!([0x28,0x40,0x48,0x64,0x68,0x7c,0x258,0x610,0x780,0x800,0x804,0xe18,0xe24,0xe28,0xe30].contains(&o));}}
}
}
'''
(out/'src/lib.rs').write_text(pre+'\n'.join(items)+model)
r=subprocess.run(['cargo','test','--offline','--manifest-path',str(out/'Cargo.toml'),'--target-dir',str(out/'cargo')]);print(json.dumps({'actual_source_sha256':hashlib.sha256(s.encode()).hexdigest(),'actual_function_sha256':[hashlib.sha256(v.encode()).hexdigest() for v in items],'scope':'host boundary/fault models, not physical GPIO/analog/I2C'},indent=2));raise SystemExit(r.returncode)
