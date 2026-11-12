#!/usr/bin/env python3
"""Actual kernel GENI admission/receipt and original allocator/policy functions, host boundary models."""
import argparse,pathlib,sys,json,hashlib,subprocess
p=argparse.ArgumentParser();p.add_argument('--tree',type=pathlib.Path,required=True);p.add_argument('--out',type=pathlib.Path,required=True);a=p.parse_args();root=pathlib.Path(__file__).resolve().parents[3];out=a.out.resolve();out.mkdir(parents=True,exist_ok=True);sys.path.insert(0,str(root/'dross/phone'));import fdt
original=a.tree.resolve().read_bytes()
def fixture(name,change):
 t=fdt.parse(original);change(t);p=out/(name+'.dtb');p.write_bytes(t.pack());return str(p)
paths={}
paths['actual']=fixture('actual',lambda t:None)
paths['clock']=fixture('bad-clock',lambda t:t.find('/soc/i2c@a90000').set('clocks',bytes.fromhex('0000002200000065000000220000006e000000220000006f')))
paths['status']=fixture('bad-status',lambda t:t.find('/soc/i2c@a90000').set('status',b'reserved\0'))
paths['reg']=fixture('bad-reg',lambda t:t.find('/soc/i2c@a90000').set('reg',bytes.fromhex('00a9400000004000')))
def lowram(t):
 n=fdt.Node('memory@a90000');n.set('device_type',b'memory\0');n.set('reg',bytes.fromhex('0000000000a900000000000000004000'));n.set('status',b'disabled\0');t.root.children.append(n)
paths['lowram']=fixture('disabled-lowram',lowram)
def no_memory(t):t.root.children=[n for n in t.root.children if n.props.get('device_type')!=b'memory\0']
paths['noram']=fixture('no-ram',no_memory)
def extract(s,needle):
 at=s.index(needle);start=s.index('{',at);depth=1;end=start+1
 while depth:depth+=(s[end]=='{')-(s[end]=='}');end+=1
 return s[at:end]
physical=(root/'dross/kernel/src/mem/physical.rs').read_text();allocator=extract(physical,'pub(crate) fn allocator_overlaps_releasable(')
power=(root/'dross/kernel/src/platform/aarch64/qcom_power.rs').read_text();policy=extract(power,'fn prepare_policy(');common_error=extract(power,'fn common_error(')
fixtures=(root/'dross/user/qcom-platform/src/tests.rs').read_text();database=extract(fixtures,'pub(crate) fn database(')
# Only the synthetic fixture is extended; both actual functions remain verbatim.
database=database.replace('("xo.lvl", &[]),','("xo.lvl", &[]), ("mss.lvl", &[0,0,48,0,128,0,0,1]), ("gfx.lvl", &[0,0,48,0,128,0,0,1]),')
database=database.replace('("SN11", &[1, 0, 0, 0, 1, 0, 2, 0]),','("SN11", &[1, 0, 0, 0, 1, 0, 2, 0]), ("SH3", &[1,0,0,0,1,0,1,0]),')
bus=fixtures[fixtures.index('pub(crate) struct Bus {'):fixtures.index('\n#[test]',fixtures.index('pub(crate) struct Bus {'))]
manifest=f'''[package]\nname="geni-kernel-host"\nversion="0.0.0"\nedition="2024"\n[workspace]\n[dependencies]\nfdt="=0.1.5"\nspin="=0.10.1"\ndross-abi={{path={json.dumps(str(root/'dross/abi'))}}}\nqcom-platform={{path={json.dumps(str(root/'dross/user/qcom-platform'))}}}\n''';(out/'Cargo.toml').write_text(manifest);(out/'src').mkdir(exist_ok=True)
pre='''use dross_abi::Error;
use qcom_platform::{self as common,ledger::Ledger,ufs::UfsPower,cmd_db::Database};
use spin::Mutex;
use std::sync::atomic::{AtomicBool,Ordering};
static ALLOCATOR_LAYOUT:Mutex<Vec<(u64,u64,bool,bool)>>=Mutex::new(Vec::new());
static RAM_OVERLAP:AtomicBool=AtomicBool::new(false);
static MAPS:std::sync::Mutex<Vec<(u64,u64)>>=std::sync::Mutex::new(Vec::new());
static MMIO:std::sync::Mutex<Option<Box<[u32;4096]>>>=std::sync::Mutex::new(None);
static CONSOLE:std::sync::Mutex<Vec<String>>=std::sync::Mutex::new(Vec::new());
#[macro_export] macro_rules! println {($($t:tt)*)=>{crate::CONSOLE.lock().unwrap().push(format!($($t)*))};}
mod mem {use dross_abi::Error;use super::ALLOCATOR_LAYOUT;
ALLOCATOR
pub fn overlaps_ram(_:u64,_:u64)->bool {super::RAM_OVERLAP.load(super::Ordering::Relaxed)}
pub fn map_mmio(base:u64,bytes:u64)->u64 {assert_eq!((base,bytes),(0xa90000,0x4000));super::MAPS.lock().unwrap().push((base,bytes));super::MMIO.lock().unwrap().as_mut().unwrap().as_mut_ptr() as u64}
}
mod boundary {use super::common::{Block,Registers,Error,Result,gcc};use super::common::rpmh::{Layout,Rsc};use std::{cell::Cell,collections::BTreeMap};BUS}
'''.replace('\nALLOCATOR\n','\n'+allocator+'\n').replace('BUS}',bus+'}')
pre+=f'#[path={json.dumps(str(root/"dross/kernel/src/platform/aarch64/qcom_geni_power.rs"))}] mod kernel;\n'+database+'\n'+common_error+'\n'+policy+'\n'
test='''#[test] fn actual_admission_allocator_policy_and_seven_read_scope(){
 *ALLOCATOR_LAYOUT.lock()=vec![(0x80000000,0x90000000,false,true)];
 let original=ALLOCATOR_LAYOUT.lock().clone();
 assert!(!mem::allocator_overlaps_releasable(0xa90000,0x4000).unwrap());
 assert!(mem::allocator_overlaps_releasable(0x80001000,4096).unwrap());
 assert_eq!(*ALLOCATOR_LAYOUT.lock(),original);
 for bytes in [0] {assert!(mem::allocator_overlaps_releasable(0,bytes).is_err());}
 assert!(mem::allocator_overlaps_releasable(u64::MAX,2).is_err());
 for data in [BAD_CLOCK,BAD_STATUS,BAD_REG,LOWRAM,NORAM]{let t=fdt::Fdt::new(data).unwrap();assert!(kernel::admit(&t).is_err());}
 let tree=fdt::Fdt::new(ACTUAL).unwrap();assert!(kernel::admit(&tree).is_ok());
 RAM_OVERLAP.store(true,Ordering::Relaxed);assert!(matches!(kernel::admit(&tree),Err(Error::AccessDenied)));RAM_OVERLAP.store(false,Ordering::Relaxed);
 *ALLOCATOR_LAYOUT.lock()=vec![(0xa90000,0xa94000,false,true)];assert!(matches!(kernel::admit(&tree),Err(Error::AccessDenied)));
 ALLOCATOR_LAYOUT.lock().clear();assert!(kernel::admit(&tree).is_err());*ALLOCATOR_LAYOUT.lock()=original;
 assert!(MAPS.lock().unwrap().is_empty());
 let mut offsets=Vec::new();let values=kernel::read_inventory(|o|{offsets.push(o);o});assert_eq!(offsets,[0x40,0x64,0x68,0x258,0xe18,0xe24,0xe28]);assert_eq!(values,offsets.as_slice());
 let mut bytes=database();let db=common::cmd_db::Database::parse(&bytes).unwrap();
 let (base,_,gpu,mss,_)=prepare_policy(&db,true,true,true,false).unwrap();assert!(gpu&&mss);
 let (_,_,gpu,mss,touch)=prepare_policy(&db,true,true,true,true).unwrap();assert!(gpu&&mss&&touch);
 let p=db.find("QUP0").unwrap().auxiliary.as_ptr() as usize-bytes.as_ptr() as usize;bytes[p+4..p+6].fill(0);
 let db=common::cmd_db::Database::parse(&bytes).unwrap();let (after,ufs,gpu,mss,touch)=prepare_policy(&db,true,true,true,true).unwrap();assert!(ufs.is_some()&&gpu&&mss&&!touch);
 let keys=|l:&Ledger|l.entries().iter().map(|e|(e.address,e.retained,e.vcd)).collect::<Vec<_>>();assert_eq!(keys(&base),keys(&after));
 kernel::register(&tree).unwrap();assert!(kernel::register(&tree).is_err());assert!(kernel::kernel_mmio_owned(0xa90000,4096));assert!(!kernel::kernel_mmio_owned(0x17980000,4096));
 let mut backing=Box::new([0;4096]);for (index,o) in [0x40,0x64,0x68,0x258,0xe18,0xe24,0xe28].iter().enumerate(){backing[o/4]=index as u32+0x100;}
 *MMIO.lock().unwrap()=Some(backing);
 let bytes=database();let db=common::cmd_db::Database::parse(&bytes).unwrap();
 let mut failed=boundary::Bus::new();let mut failed_rsc=common::rpmh::Rsc::claim(&failed,boundary::layout()).unwrap();failed.fail=0;
 assert!(kernel::acquire(&mut failed,&mut failed_rsc,&db).is_err());assert!(MAPS.lock().unwrap().is_empty());
 let mut bus=boundary::Bus::new();bus.registers.insert((0,0x184dc),1);
 let mut rsc=common::rpmh::Rsc::claim(&bus,boundary::layout()).unwrap();let plan=common::geni::TouchPower::prepare(&db).unwrap();let mut ledger=Ledger::new();plan.register_boot_policy(&db,&mut ledger).unwrap();rsc.install_ledger(ledger).unwrap();
 let held=kernel::acquire(&mut bus,&mut rsc,&db).unwrap();held.verify_held().unwrap();assert_eq!(MAPS.lock().unwrap().as_slice(),[(0xa90000,0x4000)]);
 assert_eq!(rsc.completed(),4);assert!(bus.writes.iter().filter(|(b,_,_)|*b==common::Block::Gcc).all(|(_,o,_)|[0x52000,0x5200c].contains(o)));
 assert!(CONSOLE.lock().unwrap().iter().any(|s|s.contains("status=Disabled children=0")));
}
'''
for key,symbol in [('actual','ACTUAL'),('clock','BAD_CLOCK'),('status','BAD_STATUS'),('reg','BAD_REG'),('lowram','LOWRAM'),('noram','NORAM')]:pre+=f'const {symbol}:&[u8]=include_bytes!({json.dumps(paths[key])});\n'
(out/'src/lib.rs').write_text(pre+test)
(out/'Cargo.lock').write_bytes((root/'dross/Cargo.lock').read_bytes())
r=subprocess.run(['cargo','test','--offline','--manifest-path',str(out/'Cargo.toml'),'--target-dir',str(out/'cargo')]);
print(json.dumps({'actual_source_functions':{'allocator':hashlib.sha256(allocator.encode()).hexdigest(),'policy':hashlib.sha256(policy.encode()).hexdigest(),'common_error':hashlib.sha256(common_error.encode()).hexdigest()},'tree_sha256':hashlib.sha256(original).hexdigest(),'scope':'actual module/functions against explicit host RAM/GCC/RSC boundary models, not physical IO'},indent=2));raise SystemExit(r.returncode)
