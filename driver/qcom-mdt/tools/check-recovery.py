#!/usr/bin/env python3
"""Execute actual recovery observer/control flow against an instrumented SMC.

Only the inline SMC, volatile MMIO primitives and terminal reset/stall are
instrumented. Actual source FDT checks, continuation/guard/reset-preparation,
watchdog Owner and qualification control flow execute on host. This does not
execute physical SMC/MMIO or establish a hardware recovery/timing bound.
"""
import argparse,hashlib,json,re,subprocess,sys
from pathlib import Path
p=argparse.ArgumentParser(description=__doc__);p.add_argument('--out',type=Path,required=True);a=p.parse_args()
repo=Path(__file__).resolve().parents[3];out=a.out.resolve();out.mkdir(parents=True,exist_ok=True)
source_path=repo/'dross/kernel/src/platform/aarch64/qcom_recovery.rs';guard_path=repo/'dross/kernel/src/platform/aarch64/qcom_scm.rs'
if '#[path = "qcom_scm_lock.rs"]' in guard_path.read_text():guard_path=guard_path.with_name('qcom_scm_lock.rs')
original=source_path.read_text();guard_source=guard_path.read_text()
wdt_path=repo/'dross/kernel/src/platform/aarch64/qcom_watchdog.rs'
qualification_path=repo/'dross/kernel/src/platform/aarch64/qcom_recovery_qualification.rs'
wdt_original=wdt_path.read_text();qualification_original=qualification_path.read_text()
def replace_method_body(text,marker,body):
 start=text.index(marker,text.index('impl Registers for Mmio'));opening=text.index('{',start);end=opening+1;depth=1
 while depth:depth+=(text[end]=='{')-(text[end]=='}');end+=1
 return text[:opening+1]+body+text[end-1:]
wdt_instrumented=replace_method_body(wdt_original,'fn read32(&mut self, offset:', 'crate::wdt_model::read(offset)')
wdt_instrumented=replace_method_body(wdt_instrumented,'fn write32(&mut self, offset:', 'crate::wdt_model::write(offset,value);')
qualification_instrumented,n=re.subn(r'unsafe\s*\{\s*core::arch::asm!\("msr daifset, #15",options\(nomem,nostack,preserves_flags\)\);\s*\}','crate::wdt_model::stall();',qualification_original)
assert n==1,'Qualification DAIF/stall code changed; review instrumentation'
# Compile actual matching R11 convention/IO functions as an independent frame
# oracle. Only their terminal monitor backend is instrumented; definitions,
# descriptors and function-ID/mask expressions come from hash-pinned sources.
reference=repo/'target/phone-wifi/watchdog-reference'
for item in json.loads((Path(__file__).parent.parent/'WATCHDOG-UPSTREAM.json').read_text()):
 b=(reference/item['owner']/item['path']).read_bytes()
 assert len(b)==item['bytes'] and hashlib.sha256(b).hexdigest()==item['sha256']
oem=(reference/'oneplus/drivers/soc/qcom/scm.c').read_text();header=(reference/'oneplus/include/soc/qcom/scm.h').read_text()
poweroff=(reference/'oneplus/drivers/power/reset/msm-poweroff.c').read_text()
def function(text,name):
 m=re.search(r'^(?:static\s+)?(?:u32|int|bool|void)\s+'+name+r'\([^;]*?\n\{',text,re.M|re.S);assert m,name
 end=m.end();depth=1
 while depth:depth+=(text[end]=='{')-(text[end]=='}');end+=1
 return text[m.start():end]
def macros(text,pattern):
 lines=iter(text.splitlines());result=''
 for line in lines:
  if re.match(r'#define\s+'+pattern+r'\b',line):
   result+=line+'\n'
   while line.rstrip().endswith(chr(92)):line=next(lines);result+=line+'\n'
 return result
code='''#include <stdint.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
typedef uint32_t u32;typedef uint64_t u64;typedef uint64_t phys_addr_t;
#define BIT(n) (1ull<<(n))
#define likely(x) (x)
#define pr_debug(...) ((void)0)
#define pr_err(...) ((void)0)
static unsigned scm_version;static u32 scm_version_mask;
enum {SCM_UNKNOWN,SCM_LEGACY,SCM_ARMV8_32,SCM_ARMV8_64};
static u64 probe[8],io[8];
'''
code+=macros(header,r'(?:SCM_SVC_INFO|SCM_SVC_IO|SCM_SVC_BOOT|SCM_SIP_FNID|MAX_SCM_ARGS|MAX_SCM_RETS|SCM_ARGS|SCM_ARGS_IMPL)')
code+=macros(oem,r'(?:IS_CALL_AVAIL_CMD|SMC_ATOMIC_MASK|SMC64_MASK|SMC_ATOMIC_SYSCALL|SCM_IO_READ|SCM_IO_WRITE)')
code+=macros(poweroff,r'(?:SCM_DLOAD_CMD|SCM_WDOG_DEBUG_BOOT_PART)')
code+=re.search(r'struct scm_desc \{.*?\n\};',header,re.S).group()+'\n'
code+='''static int __scm_call_armv8_64(u64 a0,u64 a1,u64 a2,u64 a3,u64 a4,u64 a5,u64 *r1,u64 *r2,u64 *r3){u64 frame[8]={a0,a1,a2,a3,a4,a5,0,0};for(unsigned i=0;i<8;i++)probe[i]=frame[i];*r1=1;return 0;}
static int __scm_call_armv8_32(u64 a0,u64 a1,u64 a2,u64 a3,u64 a4,u64 a5,u64 *r1,u64 *r2,u64 *r3){abort();}
static int scm_call_atomic1(u32 a,u32 b,u64 c){abort();}
static int scm_call_atomic2(u32 a,u32 b,u64 c,u64 d){abort();}
int scm_io_write(phys_addr_t p,u32 v);
static int scm_call(u32 a,u32 b,void *c,unsigned long d,void *e,unsigned long f){abort();}
static bool scm_dload_supported=true;static phys_addr_t tcsr_boot_misc_detect;
static int scm_call2_atomic(u32 fn_id,struct scm_desc *desc){u64 x0;
'''+re.search(r'\bx0 = fn_id \| BIT\(SMC_ATOMIC_SYSCALL\) \| scm_version_mask;',function(oem,'scm_call2_atomic')).group()+'''
u64 frame[8]={x0,desc->arginfo,desc->args[0],desc->args[1],desc->args[2],desc->args[3],0,0};for(unsigned i=0;i<8;i++)io[i]=frame[i];desc->ret[0]=0x12;return 0;}
static int scm_call2(u32 fn_id,struct scm_desc *desc){u64 x0;
'''+re.search(r'\bx0 = fn_id \| scm_version_mask;',function(oem,'__scm_call2')).group()+'''
u64 frame[8]={x0,desc->arginfo,desc->args[0],desc->args[1],desc->args[2],desc->args[3],0,0};for(unsigned i=0;i<8;i++)io[i]=frame[i];desc->ret[0]=0;return 0;}
'''+function(oem,'is_scm_armv8')+'\n'+function(oem,'scm_io_read')+'\n'+function(oem,'scm_io_write')+'\n'+function(oem,'scm_is_call_available')+'\n'+function(poweroff,'scm_set_dload_mode')+'\n'+function(poweroff,'scm_disable_sdi')+'''
int main(int argc,char **argv){if(argc!=3||!is_scm_armv8())return 2;if(scm_io_read(strtoull(argv[2],NULL,0))!=0x12)return 3;
char p[4096];snprintf(p,sizeof(p),"%s/source-probe.bin",argv[1]);FILE *f=fopen(p,"wb");fwrite(probe,1,sizeof(probe),f);fclose(f);snprintf(p,sizeof(p),"%s/source-io.bin",argv[1]);f=fopen(p,"wb");fwrite(io,1,sizeof(io),f);fclose(f);
if(scm_set_dload_mode(0,0))return 4;snprintf(p,sizeof(p),"%s/source-dload-off.bin",argv[1]);f=fopen(p,"wb");fwrite(io,1,sizeof(io),f);fclose(f);
scm_disable_sdi();snprintf(p,sizeof(p),"%s/source-sdi-off.bin",argv[1]);f=fopen(p,"wb");fwrite(io,1,sizeof(io),f);fclose(f);
scm_is_call_available(SCM_SVC_BOOT,SCM_DLOAD_CMD);snprintf(p,sizeof(p),"%s/source-dload-availability.bin",argv[1]);f=fopen(p,"wb");fwrite(io,1,sizeof(io),f);fclose(f);
scm_dload_supported=false;tcsr_boot_misc_detect=strtoull(argv[2],NULL,0);if(scm_set_dload_mode(0,0))return 5;
snprintf(p,sizeof(p),"%s/source-dload-fallback.bin",argv[1]);f=fopen(p,"wb");fwrite(io,1,sizeof(io),f);fclose(f);return 0;}
'''
(out/'source.c').write_text(code)
pattern=r'unsafe\s*\{\s*asm!\("dsb sy", "smc #0", "dsb sy",.*?options\(nostack\)\);\s*\}'
instrumented,n=re.subn(pattern,'registers = crate::monitor::invoke(registers);',original,flags=re.S)
assert n==1,'Observer asm changed: review instrumentation against new source before running'
instrumented=instrumented.replace('use core::arch::asm;','').replace('//!','//')
start=guard_source.index('static OWNED:');end=guard_source.index('/// Owns serialization',start) if '/// Owns serialization' in guard_source else len(guard_source)
guard=guard_source[start:end]
assert 'struct Serialization' in guard
sys.path.insert(0,str(repo/'dross/phone'));import fdt
stock=fdt.parse((repo/'dross/target/phone-bringup/stock-merged.dtb').read_bytes())
actual_tcsr=stock.find('/soc/restart@10ac000').cells('reg')[2]
subprocess.run(['cc','-std=gnu11','-O2',str(out/'source.c'),'-o',str(out/'source')],check=True)
subprocess.run([str(out/'source'),str(out),hex(actual_tcsr)],check=True)
stock.find('/chosen').set('dross,recovery-inventory',b'');(out/'requested.dtb').write_bytes(stock.pack())
stock.find('/chosen').props.pop('dross,recovery-inventory');(out/'unrequested.dtb').write_bytes(stock.pack())
import struct
for phase in [1,2,3]:
 stock.find('/chosen').set('dross,watchdog-qualification',struct.pack('>I',phase));(out/f'qual-{phase}.dtb').write_bytes(stock.pack())
stock.find('/chosen').props.pop('dross,watchdog-qualification')
stock.find('/chosen').set('dross,recovery-inventory',b'');stock.find('/soc/restart@10ac000').set('reg',bytes(16));(out/'wrong-resource.dtb').write_bytes(stock.pack())
(out/'Cargo.toml').write_text('[package]\nname="recovery-regression"\nversion="0.0.0"\nedition="2024"\n[workspace]\n[dependencies]\nfdt="=0.1.5"\nqcom-mdt={path='+json.dumps(str(repo/'driver/qcom-mdt'))+'}\n')
(out/'src').mkdir(exist_ok=True)
rust=r'''
#![allow(dead_code,unused_imports,unused_unsafe,unreachable_code)]
use std::sync::Mutex;
#[derive(Default)]struct Monitor{frames:Vec<[u64;8]>,responses:std::collections::VecDeque<[u64;8]>,clock:u64,call_ns:u64,tick_ns:u64,time_reads:u64,logs:Vec<String>}
static MONITOR:Mutex<Monitor>=Mutex::new(Monitor{frames:Vec::new(),responses:std::collections::VecDeque::new(),clock:0,call_ns:0,tick_ns:0,time_reads:0,logs:Vec::new()});
#[macro_export]macro_rules! println{($($arg:tt)*)=>{{let line=format!($($arg)*);crate::MONITOR.lock().unwrap().logs.push(line)}}}
mod time{pub fn now_ns()->u64{let mut m=crate::MONITOR.lock().unwrap();m.clock+=m.tick_ns;m.time_reads+=1;assert!(m.time_reads<200_000_000,"qualification time loop exceeded harness ceiling");m.clock}}
mod monitor{pub fn invoke(frame:[u64;8])->[u64;8]{let mut m=crate::MONITOR.lock().unwrap();m.frames.push(frame);m.clock+=m.call_ns;m.responses.pop_front().expect("unexpected SMC request")}}
mod mem{pub fn map_mmio(base:u64,bytes:u64)->u64{assert_eq!((base,bytes),(0x17980000,0x1000));0x10000000}}
struct Wdt{words:[u32;6],writes:Vec<(usize,u32)>,reset_at:u64,rate:u64,resets:u32,masked:bool,reset_writes:u32,delay_reads:u32,pending_reads:Option<u32>,no_pet_reset:bool,unstable_after_pet:bool,status_reads:u32}
static WDT:Mutex<Wdt>=Mutex::new(Wdt{words:[0,0,0,0,0x7ffff,0xfffff],writes:Vec::new(),reset_at:0,rate:32765,resets:0,masked:false,reset_writes:0,delay_reads:0,pending_reads:None,no_pet_reset:false,unstable_after_pet:false,status_reads:0});
mod wdt_model{
 pub fn read(offset:usize)->u32{let now=crate::MONITOR.lock().unwrap().clock;let mut w=crate::WDT.lock().unwrap();if offset==12&&w.words[2]&1!=0{w.status_reads+=1;if w.unstable_after_pet&&w.reset_writes>=2{return w.status_reads*2}if let Some(n)=w.pending_reads{if n==0{w.reset_at=now;w.pending_reads=None;}else{w.pending_reads=Some(n-1);}}(((now-w.reset_at)*w.rate/1_000_000_000)as u32&0xfffff)<<1}else{w.words[offset/4]}}
 pub fn write(offset:usize,value:u32){let now=crate::MONITOR.lock().unwrap().clock;let mut w=crate::WDT.lock().unwrap();w.writes.push((offset,value));w.words[offset/4]=value;if offset==4{w.reset_writes+=1;if w.reset_writes>=2&&w.no_pet_reset{}else if w.reset_writes>=2&&w.delay_reads!=0{w.pending_reads=Some(w.delay_reads);}else{w.reset_at=now;w.words[3]=0;}}}
 pub fn reset()->!{crate::WDT.lock().unwrap().resets+=1;panic!("instrumented PSCI reset")}
 pub fn stall()->!{crate::WDT.lock().unwrap().masked=true;panic!("instrumented masked stall")}
}
mod platform{
 pub mod qcom_scm{use core::sync::atomic::{AtomicBool,Ordering};use qcom_mdt::{Error,Result};
__GUARD__
 }
 pub mod qcom_recovery{
__OBSERVER__
 }
 pub mod qcom_watchdog{
__WATCHDOG__
 }
 pub mod qcom_recovery_qualification{
__QUALIFICATION__
 }
 pub mod power{pub(super)fn psci_reset()->!{crate::wdt_model::reset()}}
 pub fn inventory(tree:&fdt::Fdt<'_>){qcom_recovery::inventory_if_requested(tree)}
 pub fn qualify(tree:&fdt::Fdt<'_>){qcom_recovery_qualification::run_if_requested(tree)}
 pub fn lane_free()->bool{match qcom_scm::Serialization::acquire(){Ok(g)=>{unsafe{g.release_definitive()};true},Err(_)=>false}}
}
fn response(a0:i64,a1:u64,a6:u64)->[u64;8]{[a0 as u64,a1,0xabc,0xdef,0x123,0x456,a6,0x789]}
fn main(){
 let args:Vec<_>=std::env::args().collect();let case=&args[1];let dir=std::path::Path::new(&args[2]);
 let decode=|name:&str|->[u64;8]{let b=std::fs::read(dir.join(name)).unwrap();assert_eq!(b.len(),64);std::array::from_fn(|n|u64::from_le_bytes(b[n*8..n*8+8].try_into().unwrap()))};
 let probe=decode("source-probe.bin");let io=decode("source-io.bin");let dload=decode("source-dload-off.bin");let sdi=decode("source-sdi-off.bin");let avail=decode("source-dload-availability.bin");let fallback=decode("source-dload-fallback.bin");
 if case.starts_with("qual-"){
  std::panic::set_hook(Box::new(|_|{}));
  let all=vec![probe,avail,dload,io,sdi,io];let mut expected=all.clone();let mut responses=vec![response(0,1,0),response(0,1,0),response(0,0,0),response(0,0,0),response(0,0,0),response(0,0,0)];
  let mut free=true;let mut phase=1;let mut writes=0;let mut resets=0;let mut masked=false;
  if case=="qual-success-1"{writes=7;}
  else if case=="qual-fallback-success"{expected[2]=fallback;responses[1]=response(0,0,0);writes=7;}
  else if case=="qual-fallback-negative"{expected[2]=fallback;responses[1]=response(0,0xffff_ffff,0);writes=7;}
  else if case=="qual-fallback-upper32"{expected[2]=fallback;responses[1]=response(0,0x1_00000000,0);writes=7;}
  else if case=="qual-positive-availability2"{responses[1]=response(0,2,0);writes=7;}
  else if case=="qual-pet-delayed"{crate::WDT.lock().unwrap().delay_reads=8;writes=7;}
  else if case=="qual-pet-no-reset"{crate::WDT.lock().unwrap().no_pet_reset=true;writes=6;resets=1;}
  else if case=="qual-pet-snapshot-failure"{crate::WDT.lock().unwrap().unstable_after_pet=true;writes=6;resets=1;}
  else if case=="qual-success-2"{writes=6;phase=2;masked=true;}
  else if case=="qual-counter-stopped"{crate::WDT.lock().unwrap().rate=0;writes=5;resets=1;}
  else if case=="qual-timer-stopped"{writes=5;resets=1;}
  else if case=="qual-bad-phase"{phase=3;responses.clear();expected.clear();}
  else if case=="qual-inherited-enabled"{crate::WDT.lock().unwrap().words[2]=1;responses.clear();expected.clear();}
  else if case=="qual-unavailable"{responses=vec![response(0,0,0)];expected.truncate(1);}
  else if case=="qual-readback-first"{responses.truncate(4);responses[3]=response(0,0x10,0);expected.truncate(4);}
  else if case=="qual-readback-final"{responses[5]=response(0,0x10,0);}
  else if case.starts_with("qual-reject-"){let n:usize=case.rsplit('-').next().unwrap().parse().unwrap();responses.truncate(n+1);responses[n]=response(-1,0xdead,0);expected.truncate(n+1);}
  else if case.starts_with("qual-unknown-"){let n:usize=case.rsplit('-').next().unwrap().parse().unwrap();responses.truncate(n+1);responses[n]=response(2,0xdead,0);expected.truncate(n+1);free=false;}
  else if case=="qual-direct-setter-unsupported"{responses.truncate(3);responses[2]=response(-4,0,0);expected.truncate(3);}
  else if case=="qual-fallback-setter-rejected"{expected[2]=fallback;responses[1]=response(0,0,0);responses.truncate(3);responses[2]=response(-1,0,0);expected.truncate(3);}
  else if case=="qual-interrupted-setter-deadline"{responses=vec![response(0,1,0),response(0,1,0),response(1,0xdead,0x123)];expected.truncate(3);crate::MONITOR.lock().unwrap().call_ns=250_000_000;free=false;}
  else{panic!("unknown qualification case")}
  crate::MONITOR.lock().unwrap().responses=responses.into();if case!="qual-timer-stopped"{crate::MONITOR.lock().unwrap().tick_ns=100_000;}
  let bytes=std::fs::read(dir.join(format!("qual-{phase}.dtb"))).unwrap();let tree=fdt::Fdt::new(&bytes).unwrap();let _=std::panic::catch_unwind(||platform::qualify(&tree));
  let m=crate::MONITOR.lock().unwrap();assert_eq!(m.frames,expected);assert!(m.responses.is_empty());
  if case=="qual-pet-delayed"{let log=m.logs.iter().find(|s|s.contains("pet counter_before=")).unwrap();assert!(!log.contains("immediate=0"));assert!(log.contains("reset_seen=true"));}
  if case=="qual-timer-stopped"{assert!((120_000_000..120_000_100).contains(&m.time_reads),"both actual stopped-timer and diagnostic ceilings must execute");}
  drop(m);
  let w=crate::WDT.lock().unwrap();assert_eq!(w.writes.len(),writes,"WDT write count");assert_eq!(w.resets,resets,"PSCI fallback");assert_eq!(w.masked,masked,"masked stall");
  if writes==7{assert_eq!(w.writes.last(),Some(&(8,0)));}if writes==5||writes==6{assert_eq!(w.words[2],1,"uncertain/stalled WDT must remain armed");}
  drop(w);assert_eq!(platform::lane_free(),free);std::println!("PASS {case}: {} frames, {writes} WDT writes, {resets} reset requests, masked={masked}",expected.len());return;
 }
 let mut expected=vec![probe,io];let mut free=true;let mut filename="requested.dtb";
 let mut responses=vec![response(0,1,0),response(0,0x12,0)];
 match case.as_str(){
  "success"=>{},
  "probe-continuation"=>{responses=vec![response(1,0xdead,0x987654),response(0,1,0),response(0,0x12,0)];let mut resume=probe;resume[0]=1;resume[6]=0x987654;expected=vec![probe,resume,io];},
  "io-continuation"=>{responses=vec![response(0,1,0),response(1,0xdead,0x123456),response(0,0x12,0)];let mut resume=io;resume[0]=1;resume[6]=0x123456;expected=vec![probe,io,resume];},
  "nonboolean-availability"=>{responses=vec![response(0,2,0)];expected=vec![probe];},
  "unknown-probe"=>{responses=vec![response(2,1,0)];expected=vec![probe];free=false;},
  "unknown-io"=>{responses=vec![response(0,1,0),response(2,0xdead,0)];free=false;},
  "rejected-io"=>{responses=vec![response(0,1,0),response(-1,0xdead,0)];},
  "busy-probe"=>{responses=vec![response(-12,1,0)];expected=vec![probe];},
  "continuation-limit"=>{responses=vec![response(1,0xdead,7);16];let mut resume=probe;resume[0]=1;resume[6]=7;expected=vec![probe];expected.extend(vec![resume;15]);free=false;},
  "continuation-deadline"=>{responses=vec![response(1,0xdead,7)];expected=vec![probe];MONITOR.lock().unwrap().call_ns=250_000_000;free=false;},
  "unrequested"=>{expected.clear();responses.clear();filename="unrequested.dtb";},
  "wrong-resource"=>{expected.clear();responses.clear();filename="wrong-resource.dtb";},
  _=>panic!("unknown case")
 }
 MONITOR.lock().unwrap().responses=responses.into();
 let bytes=std::fs::read(dir.join(filename)).unwrap();let tree=fdt::Fdt::new(&bytes).unwrap();platform::inventory(&tree);
 let m=MONITOR.lock().unwrap();assert_eq!(m.frames,expected,"issued frames");assert!(m.responses.is_empty());
 if case=="rejected-io"||case=="unknown-io"{assert!(m.logs.iter().any(|s|s.contains("value unverified")));assert!(!m.logs.iter().any(|s|s.contains("transport=0 value=")));}
 drop(m);assert_eq!(platform::lane_free(),free,"shared serialization/quarantine");std::println!("PASS {case}: {} issued frames; shared lane free={free}",expected.len());
}
'''.replace('__GUARD__',guard).replace('__OBSERVER__',instrumented).replace('__WATCHDOG__',wdt_instrumented.replace('//!','//')).replace('__QUALIFICATION__',qualification_instrumented.replace('//!','//'))
(out/'src/main.rs').write_text(rust)
subprocess.run(['cargo','build','--offline','--release','--manifest-path',str(out/'Cargo.toml'),'--target-dir',str(out/'target')],check=True)
cases=['success','probe-continuation','io-continuation','nonboolean-availability','unknown-probe','unknown-io','rejected-io','busy-probe','continuation-limit','continuation-deadline','unrequested','wrong-resource']
cases+=['qual-success-1','qual-success-2','qual-counter-stopped','qual-timer-stopped','qual-bad-phase','qual-inherited-enabled','qual-unavailable','qual-readback-first','qual-readback-final','qual-interrupted-setter-deadline']
cases += ['qual-fallback-success','qual-fallback-negative','qual-fallback-upper32','qual-positive-availability2','qual-direct-setter-unsupported','qual-fallback-setter-rejected']
cases += ['qual-pet-delayed','qual-pet-no-reset','qual-pet-snapshot-failure']
cases += [f'qual-{kind}-{n}'for kind in ['reject','unknown']for n in range(6)]
for case in cases:subprocess.run([str(out/'target/release/recovery-regression'),case,str(out)],check=True,timeout=45)
import struct
for name in ['source-dload-off.bin','source-sdi-off.bin','source-dload-availability.bin','source-dload-fallback.bin']:
 print(name,[hex(v)for v in struct.unpack('<8Q',(out/name).read_bytes())])
print(json.dumps({'observer_sha256':hashlib.sha256(original.encode()).hexdigest(),'guard_source_sha256':hashlib.sha256(guard_source.encode()).hexdigest(),'watchdog_sha256':hashlib.sha256(wdt_original.encode()).hexdigest(),'qualification_sha256':hashlib.sha256(qualification_original.encode()).hexdigest(),'cases':cases,'instrumentation':'SMC, volatile MMIO and terminal reset/stall replaced; actual FDT/continuation/guard/Owner/qualification control flow executed','physical_calls':0},indent=2))
