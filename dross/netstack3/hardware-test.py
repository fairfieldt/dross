#!/usr/bin/env python3
"""Build a finite, self-contained native hardware acceptance launcher. Does not boot hardware."""
from pathlib import Path
import argparse, subprocess, json, hashlib, shutil
HERE=Path(__file__).resolve().parent
p=argparse.ArgumentParser(description=__doc__)
p.add_argument('--arch',choices=['x86_64','riscv64'],default='x86_64')
a=p.parse_args();target={'x86_64':'x86_64-unknown-none','riscv64':'riscv64gc-unknown-none-elf'}[a.arch]
out=HERE/'target/hardware-test'/a.arch;out.mkdir(parents=True,exist_ok=True)
subprocess.run(['cargo','build','--locked','-p','oscar-netstack3-engine','-p','oscar-netd','--bins','--release','--target',target],cwd=HERE,check=True)
sysroot=Path(subprocess.check_output(['rustc','--print','sysroot'],cwd=HERE,text=True).strip())
objcopy=next(sysroot.glob('lib/rustlib/*/bin/llvm-objcopy'),None) or shutil.which('llvm-objcopy') or '/opt/homebrew/opt/llvm/bin/llvm-objcopy'
inputs={}
for name in ['ip-link-test','engine-test','dual-stack-test','native-net-test','unix-netd']:
 src=HERE/'target'/target/'release'/name;dst=out/(name+'.elf')
 subprocess.run([objcopy,'--strip-all',src,dst],check=True)
 inputs[name]={'source_sha256':hashlib.sha256(src.read_bytes()).hexdigest(),'elf_sha256':hashlib.sha256(dst.read_bytes()).hexdigest()}
crate=out/'launcher';(crate/'src').mkdir(parents=True,exist_ok=True)
(crate/'Cargo.toml').write_text(f'''[package]
name="ip-link-hardware-test"
version="0.1.0"
edition="2024"
[workspace]
[dependencies]
dross-rt={{path={json.dumps(str(HERE.parent/'user/rt'))}}}
dross-abi={{path={json.dumps(str(HERE.parent/'abi'))}}}
[profile.release]
panic="abort"
''')
(crate/'build.rs').write_text('fn main(){println!("cargo:rustc-link-arg=-T'+str(HERE.parent/'user/user.ld')+'");}')
source='''#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Handle,sys,bootstrap::{self,Bootstrap,Builder},owned::Memory};
dross_rt::main!(main);
fn image(bytes:&[u8])->Memory {
 let size=(bytes.len()+4095)&!4095;
 let m=Memory::create(size as u64,0).unwrap();
 let map=m.map(0,size as u64,dross_abi::vm::READ|dross_abi::vm::WRITE).unwrap();
 unsafe {core::ptr::copy_nonoverlapping(bytes.as_ptr(),map.as_mut_ptr().unwrap(),bytes.len());}
 map.unmap().unwrap();m
}
fn main(boot:Handle)->i32 {
 #[cfg(not(target_arch="riscv64"))]
 let system=Bootstrap::read(boot).unwrap().handle("resource/system");
 #[cfg(target_arch="riscv64")]
 let system={let mut descriptor=[0;64];let mut handles=[Handle(0);64];
  let (n,nh)=sys::channel_read(boot,&mut descriptor,&mut handles,sys::after_ms(15000)).unwrap();
  assert_eq!((n,nh),(16,4));
  // Preserve powered warm-reset access. No SBI shutdown on the Unmatched.
  for handle in &handles[..nh] {sys::close(*handle).unwrap();}
  None::<Handle>};
 let service=image(SERVICE);let fixture=image(FIXTURE);
 for (name,bytes) in [("ip-link-test",RAW),("engine-test",ETH),("dual-stack-test",DUAL),("native-net-test",FIXTURE)] {
  let m=image(bytes);
  let seed=if name=="native-net-test" {Builder::default().value("mode","ip-fixture")
   .handle("module/unix-netd",sys::dup(service.as_handle().as_raw(),dross_abi::rights::ALL).unwrap())
   .handle("module/native-net-test",sys::dup(fixture.as_handle().as_raw(),dross_abi::rights::ALL).unwrap())}
   else {Builder::default()};
  let child=bootstrap::spawn(m.as_handle().as_raw(),name,seed,u64::MAX).unwrap();
  let result=sys::process_wait(child,sys::after_ms(60000));sys::close(child).unwrap();
  dross_rt::println!("ip-link-hardware: {} exit {:?}",name,result);
  assert_eq!(result,Ok(0));
 }
 dross_rt::println!("ip-link-hardware: ALL PASSED");
 if let Some(system)=system {sys::system_exit(system,0);}
 0
}
'''
for symbol,name in [('RAW','ip-link-test'),('ETH','engine-test'),('DUAL','dual-stack-test'),('FIXTURE','native-net-test'),('SERVICE','unix-netd')]:source+=f'static {symbol}:&[u8]=include_bytes!({json.dumps(str(out/(name+".elf")))});\n'
(crate/'src/main.rs').write_text(source)
subprocess.run(['cargo','build','--release','--manifest-path',crate/'Cargo.toml','--target',target,'--target-dir',out/'build'],cwd=HERE,check=True)
elf=out/'ip-link-hardware-test';subprocess.run([objcopy,'--strip-all',out/'build'/target/'release/ip-link-hardware-test',elf],check=True)
inputs['launcher']={'sha256':hashlib.sha256(elf.read_bytes()).hexdigest(),'bytes':elf.stat().st_size}
(out/'inputs.json').write_text(json.dumps(inputs,indent=2)+'\n');print(elf)
