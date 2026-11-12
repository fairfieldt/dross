#!/usr/bin/env python3
"""Compile actual unregistered amp backend, recording CPU models and A64 refusal-only boundary checks. No IO."""
import argparse,pathlib,json,subprocess,hashlib,sys
p=argparse.ArgumentParser();p.add_argument('--tree',type=pathlib.Path,required=True);p.add_argument('--out',type=pathlib.Path,required=True);a=p.parse_args();root=pathlib.Path(__file__).resolve().parents[3];out=a.out.resolve();out.mkdir(parents=True,exist_ok=True);(out/'src').mkdir(exist_ok=True)
sys.path.insert(0,str(root/'dross/phone'));import fdt
original=a.tree.read_bytes();paths=[]
def fixture(name,fn):
 t=fdt.parse(original);fn(t);q=out/(name+'.dtb');q.write_bytes(t.pack());return q
base=fixture('actual',lambda _:None)
def change(path,key,val):return lambda t:t.find(path).set(key,val)
# This tool uses the same parser as the phone builder; failures below reject altered metadata.
for name,node,key,val in [('v1','/soc/pinctrl@03400000','compatible',b'qcom,sdm845-pinctrl\0'),('slave','/soc/i2c@890000/max98927@3a','reg',bytes.fromhex('0000003b')),('supply','/soc/i2c@890000/max98927@3a','vdd-supply',bytes.fromhex('00000001')),('clock','/soc/i2c@890000','clocks',bytes(24)),('irq','/soc/i2c@890000','interrupts',bytes(12)),('reset','/soc/i2c@890000/max98927@3a','maxim,98927-reset-gpio',bytes(12)),('ram','/memory','reg',bytes.fromhex('00000000008900000000000000004000'))]:
 paths.append(fixture(name,change(node,key,val)))
def extract(text,needle):
 st=text.index(needle);at=text.index('{',st);end=at+1;depth=1
 while depth:depth+=(text[end]=='{')-(text[end]=='}');end+=1
 return text[st:end]
fixture_src=(root/'dross/user/qcom-platform/src/tests.rs').read_text();database=extract(fixture_src,'pub(crate) fn database(');bus=fixture_src[fixture_src.index('pub(crate) struct Bus {'):fixture_src.index('\n#[test]',fixture_src.index('pub(crate) struct Bus {'))]
(out/'Cargo.toml').write_text(f'''[package]\nname="speaker-probe-actual-source"\nversion="0.0.0"\nedition="2024"\n[workspace]\n[dependencies]\nfdt="=0.1.5"\nspin="=0.10.1"\ndross-abi={{path={json.dumps(str(root/'dross/abi'))}}}\nqcom-geni={{path={json.dumps(str(root/'driver/qcom-geni'))}}}\nqcom-platform={{path={json.dumps(str(root/'dross/user/qcom-platform'))}}}\n''')
pre=r'''#![cfg_attr(not(test),no_std)]
#![allow(dead_code,unused_imports)]
extern crate alloc;
extern crate self as qcom_audio;
#[macro_export]macro_rules! println{($($v:tt)*)=>{let _=format_args!($($v)*);};}
mod mem {use core::sync::atomic::{AtomicBool,Ordering};pub static FORBID:AtomicBool=AtomicBool::new(false);pub fn overlaps_ram(_:u64,_:u64)->bool{FORBID.load(Ordering::SeqCst)}pub fn allocator_overlaps_releasable(_:u64,_:u64)->Result<bool,dross_abi::Error>{Ok(FORBID.load(Ordering::SeqCst))}pub fn map_mmio(_:u64,_:u64)->u64{panic!("unregistered test boundary: no native mapping")}}
mod time{pub fn now_ns()->u64{0}}
mod irq{pub struct MaskedInterrupt;impl MaskedInterrupt{pub fn claim(_:u32,_:impl Fn()->Result<(),dross_abi::Error>)->Result<Self,dross_abi::Error>{Err(dross_abi::Error::NotSupported)}pub fn verify_disabled(&self)->Result<(),dross_abi::Error>{Err(dross_abi::Error::NotSupported)}}}
mod qcom_power{pub unsafe trait OperationGuard:Send{fn deadline(&self)->u64;fn verify_deadline(&self,now:u64,deadline:u64)->Result<(),dross_abi::Error>;fn complete_after_healthy_publication(&mut self)->Result<(),dross_abi::Error>;}}
'''
pre+=f'#[path={json.dumps(str(root/"driver/qcom-audio/src/speaker_power.rs"))}]pub mod speaker_power;\n#[path={json.dumps(str(root/"dross/kernel/src/platform/aarch64/qcom_speaker_probe.rs"))}]mod kernel;\n'
pre+='#[cfg(test)] mod boundary {use qcom_platform::{Block,Registers,Error,Result,gcc};use qcom_platform::rpmh::{Layout,Rsc};use std::{cell::Cell,collections::BTreeMap};'+bus+'}\n#[cfg(test)]'+database+'\n'
pre+=f'#[cfg(test)] const FIXTURE:&[u8]=include_bytes!({json.dumps(str(base))});\n#[cfg(test)] const BAD_FIXTURES:&[&[u8]]=&['+','.join('include_bytes!('+json.dumps(str(q))+')'for q in paths)+'];\n'
(out/'src/lib.rs').write_text(pre)
commands=[['cargo','test','--offline','--manifest-path',str(out/'Cargo.toml'),'--target-dir',str(out/'cargo'),'--','--test-threads=1'],['cargo','check','--offline','--manifest-path',str(out/'Cargo.toml'),'--target-dir',str(out/'cargo'),'--target','aarch64-unknown-none-softfloat']]
for cmd in commands:subprocess.run(cmd,check=True)
files=[root/'driver/qcom-audio/src/speaker_power.rs',root/'dross/kernel/src/platform/aarch64/qcom_speaker_probe.rs',root/'dross/kernel/src/platform/aarch64/qcom_speaker_probe_tests.rs',pathlib.Path(__file__).resolve()]
print(json.dumps({'scope':__doc__,'result':'PASS','positive_coverage':'actual metadata/pad/routing/read-only-pointer/power-policy functions; original common RSC/ledger in recording model','native_boundary':'actual backend body A64 checked; IRQ/map boundary always refuses in harness, no native ownership/whole-acquire success claim','source_sha256':{str(q):hashlib.sha256(q.read_bytes()).hexdigest()for q in files},'fixture_sha256':hashlib.sha256(original).hexdigest(),'hardware_operations':0},indent=2))
