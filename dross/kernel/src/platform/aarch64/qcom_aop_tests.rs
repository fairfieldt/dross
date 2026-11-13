//! Actual broker/adapter on CPU register, clock and guard decision models.
//! No provider is installed; this is not native mapping/ownership proof.
extern crate std;
use super::*;
use alloc::{sync::Arc, vec, vec::Vec};
use core::cell::Cell;
use std::collections::BTreeMap;
use qcom_platform::{Block, cmd_db::Database, ledger::{Ledger,BcmEncoding}, rpmh::{Rsc,Layout,Command}};
struct Bus {
    words:Vec<u32>, writes:Vec<(u32,u32)>, kicks:u32, factories:u32,
    auto_link:bool, auto_ack:bool, fail_at_write:Option<usize>,
}
static BUS:Mutex<Option<Arc<Mutex<Bus>>>>=Mutex::new(None);
pub(super) struct Io(Arc<Mutex<Bus>>);
pub(super) fn io()->Io {
    let bus=BUS.lock().as_ref().unwrap().clone();bus.lock().factories+=1;Io(bus)
}
impl qmp::Registers for Io {
    fn read32(&mut self,o:u32)->mss::Result<u32>{
        if o&3!=0||o>=0x400{return Err(mss::Error::Range);}Ok(self.0.lock().words[o as usize/4])
    }
    fn write32(&mut self,o:u32,v:u32)->mss::Result<()> {
        let mut b=self.0.lock();
        if b.fail_at_write==Some(b.writes.len()){return Err(mss::Error::Backend);}
        if o&3!=0||o>=0x400{return Err(mss::Error::Range);}
        b.writes.push((o,v));b.words[o as usize/4]=v;Ok(())
    }
    fn barrier(&mut self){}
    fn kick(&mut self)->mss::Result<()> {
        let mut b=self.0.lock();b.kicks+=1;
        if b.auto_link {b.words[0x28/4]=UP;b.words[0x30/4]=UP;}
        if b.auto_ack&&b.words[0x100/4]==96{b.words[0x100/4]=0;}
        Ok(())
    }
}
use qmp::{UP,DOWN,MAGIC};
fn reset()->Arc<Mutex<Bus>> {
    *OWNER.lock()=State{resources:None,admitted:[false;2],mailbox:None,poisoned:false};
    let mut words=vec![0;0x400/4];
    words[..16].copy_from_slice(&[MAGIC,1,0,UP,DOWN,UP,DOWN,128,0x80,DOWN,DOWN,DOWN,DOWN,128,0x100,0]);
    let bus=Arc::new(Mutex::new(Bus{words,writes:Vec::new(),kicks:0,factories:0,auto_link:true,auto_ack:true,fail_at_write:None}));
    *BUS.lock()=Some(bus.clone());bus
}
fn register_clients(modem:bool,adsp:bool) {
    let data=std::fs::read(std::env::var("ADSP_TEST_DTB").expect("explicit CPU FDT fixture")).unwrap();
    let tree=fdt::Fdt::new(&data).unwrap();
    if modem{register(&tree,Load::ModemLoadOn).unwrap();}
    if adsp{super::super::qcom_adsp_power::register(&tree).unwrap();}
}
struct Guard { checks:Cell<usize>, fail_at:Option<usize>, deadline:u64 }
impl Guard {fn healthy()->Self{Self{checks:Cell::new(0),fail_at:None,deadline:crate::time::now_ns()+5_000_000_000}}}
// SAFETY: CPU test decision stub only, never installed in a native provider.
// Native finite watchdog admission is independently tested by its actual model.
unsafe impl OperationGuard for Guard {
    fn deadline(&self)->u64{self.deadline}
    fn verify_deadline(&self,now:u64,deadline:u64)->Result<(),Error>{
        let n=self.checks.get()+1;self.checks.set(n);
        if deadline!=self.deadline()||now>=deadline||self.fail_at.is_some_and(|at|n>=at){Err(Error::TimedOut)}else{Ok(())}
    }
    fn complete_after_healthy_publication(&mut self)->Result<(),Error>{panic!("adapter may not publish/complete the actual power guard")}
}
struct RscIo {
    words:BTreeMap<u32,u32>, writes:Vec<(u32,u32)>, time:Cell<u64>,
    complete:bool, fail_batch:Option<usize>, sent:Vec<Vec<Command>>, required_client:Option<Load>,
}
impl RscIo {
    fn new()->Self{Self{words:[(0,0x10100),(12,0x80008104),(0xd18,1),(0xd18+672,1)].into(),
        writes:Vec::new(),time:Cell::new(0),complete:true,fail_batch:None,sent:Vec::new(),required_client:None}}
}
impl Registers for RscIo {
    fn read(&self,b:Block,o:u32)->qcom_platform::Result<u32>{assert_eq!(b,Block::Rsc);Ok(*self.words.get(&o).unwrap_or(&0))}
    fn write(&mut self,b:Block,o:u32,v:u32)->qcom_platform::Result<()> {
        assert_eq!(b,Block::Rsc);
        if let Some(client)=self.required_client {
            assert!(OWNER.lock().mailbox.as_ref().unwrap().receipt(client).is_ok(),"RSC effect before actual client ACK");
        }
        self.writes.push((o,v));self.words.insert(o,v);
        if o==0xd08 {self.words.insert(0xd04,0);}
        if o==0xd14&&v&(1<<24)!=0 {
            let enabled=*self.words.get(&0xd1c).unwrap_or(&0);let mut batch=Vec::new();
            for i in 0..16 {if enabled&(1<<i)!=0{batch.push(Command{address:self.words[&(0xd34+20*i)],data:self.words[&(0xd38+20*i)]});}}
            self.sent.push(batch);
            if self.complete&&self.fail_batch!=Some(self.sent.len()) {
                self.words.insert(0xd04,1);
                for i in 0..16 {self.words.insert(0xd3c+20*i,1<<8|1<<16);}
            }
        }
        Ok(())
    }
    fn now_us(&self)->u64{self.time.get()}
    fn pause(&mut self){self.time.set(self.time.get()+100)}
}
fn database()->Vec<u8> {
    let cx:&[u8]=&[0,0,16,0,48,0,64,0,128,0,192,0,0,1,128,1,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0];
    let xo:&[u8]=&[0,0,32,0,80,0,128,0];
    let groups:[(u16,&[(&str,&[u8])]);2]=[
        (3,&[("cx.lvl",cx),("xo.lvl",xo),("mx.lvl",cx),("mss.lvl",cx)]),
        (5,&[("CE0",&[0x92,0x10,0,0,8,0,6,0]),("SN11",&[0xc0,0x27,9,0,16,0,3,0]),
            ("SN0",&[1,0,0,0,16,0,3,0]),("SH0",&[1,0,0,0,64,0,1,0]),
            ("MC0",&[1,0,0,0,16,0,0,0]),("ACV",&[0x40,0x42,0x0f,0,0,0,11,0])])];
    let mut bytes=vec![0;1024];bytes[..4].copy_from_slice(&1u32.to_le_bytes());bytes[4..8].copy_from_slice(&[0xdb,0x30,3,12]);let mut at=144;
    for (group,(kind,entries)) in groups.into_iter().enumerate() {
        let h=8+group*16;let auxiliary=at+entries.len()*24;
        bytes[h..h+2].copy_from_slice(&kind.to_le_bytes());bytes[h+2..h+4].copy_from_slice(&((at-144)as u16).to_le_bytes());
        bytes[h+4..h+6].copy_from_slice(&((auxiliary-144)as u16).to_le_bytes());bytes[h+6..h+8].copy_from_slice(&(entries.len()as u16).to_le_bytes());let mut next=auxiliary;
        for (i,(name,data)) in entries.iter().enumerate() {
            let p=at+i*24;bytes[p..p+name.len()].copy_from_slice(name.as_bytes());
            let address=(u32::from(kind)<<16)+(i as u32+1)*16;bytes[p+16..p+20].copy_from_slice(&address.to_le_bytes());
            bytes[p+20..p+22].copy_from_slice(&(data.len()as u16).to_le_bytes());bytes[p+22..p+24].copy_from_slice(&((next-auxiliary)as u16).to_le_bytes());
            bytes[next..next+data.len()].copy_from_slice(data);next+=data.len();
        }at=next;
    }bytes
}
fn new_rsc(io:&RscIo,db:&Database<'_>)->Rsc {
    let mut ledger=Ledger::new();qcom_audio::power::Plan::prepare(db).unwrap().register_boot_policy(db,&mut ledger).unwrap();
    qcom_platform::mss::MssPower::prepare(db).unwrap().register_boot_policy(db,&mut ledger).unwrap();
    let mut r=Rsc::claim(io,Layout{driver:2,tcs_offset:0xd00,active_first:0,active_count:2,total_count:8}).unwrap();r.install_ledger(ledger).unwrap();r
}
#[test]
fn actual_broker_two_clients_keep_distinct_receipts_and_one_transport() {
    for (first,second) in [(Load::ModemLoadOn,Load::AdspLoadOn),(Load::AdspLoadOn,Load::ModemLoadOn)] {
        let bus=reset();register_clients(true,true);let mut io=RscIo::new();let guard=Guard::healthy();
        let a=load_on(&mut io,first,&guard).unwrap();assert_eq!(a.generation(),1);
        assert!(OWNER.lock().mailbox.as_ref().unwrap().receipt(second).is_err());let writes=bus.lock().writes.len();
        let b=load_on(&mut io,second,&guard).unwrap();assert_eq!(b.generation(),2);
        verify(&a).unwrap();verify(&b).unwrap();
        assert_eq!(bus.lock().factories,1);assert!(bus.lock().writes[writes..].iter().all(|&(o,_)|(0x100..0x164).contains(&o)));
        let n=bus.lock().writes.len();assert_eq!(load_on(&mut io,first,&guard).unwrap().generation(),1);assert_eq!(n,bus.lock().writes.len());
    }
}
#[test]
fn actual_broker_stale_ack_partial_publish_timeout_and_guard_failure_never_ack_adsp() {
    for case in 0..4 {
        let bus=reset();register_clients(true,true);let mut io=RscIo::new();let guard=Guard::healthy();
        let modem=load_on(&mut io,Load::ModemLoadOn,&guard).unwrap();
        let before=bus.lock().writes.len();
        match case{0=>bus.lock().auto_ack=false,1=>bus.lock().fail_at_write=Some(before+3),2=>bus.lock().words[0x100/4]=12,_=>{}}
        let limited=Guard{fail_at:Some(12),..Guard::healthy()};
        let active:&dyn OperationGuard=if case==3{&limited}else{&guard};
        assert!(load_on(&mut io,Load::AdspLoadOn,active).is_err());assert!(verify(&modem).is_err());
        assert_eq!(bus.lock().factories,1);assert!(OWNER.lock().poisoned);
        assert!(OWNER.lock().mailbox.as_ref().unwrap().receipt(Load::AdspLoadOn).is_err());
        if case==1{assert_eq!(bus.lock().words[0x100/4],0);assert_eq!(bus.lock().writes.len()-before,3);}
        if case==2{assert_eq!(bus.lock().words[0x100/4],12);assert_eq!(bus.lock().writes.len(),before);}
    }
    let bus=reset();register_clients(false,true);let mut io=RscIo::new();let guard=Guard{fail_at:Some(1),..Guard::healthy()};
    assert!(load_on(&mut io,Load::AdspLoadOn,&guard).is_err());assert_eq!(bus.lock().factories,0);assert!(bus.lock().writes.is_empty());
}
#[test]
fn actual_adsp_power_orders_aop_before_rsc_and_requires_both_batches() {
    let _=reset();register_clients(false,true);let bytes=database();let db=Database::parse(&bytes).unwrap();
    let mut io=RscIo::new();let mut rsc=new_rsc(&io,&db);io.required_client=Some(Load::AdspLoadOn);
    let held=super::super::qcom_adsp_power::acquire(&mut io,&mut rsc,&db,&Guard::healthy()).unwrap();
    held.verify_held().unwrap();assert_eq!(rsc.completed(),2);assert_eq!(io.sent.len(),2);
    assert_eq!(io.sent[0].len(),2);assert_eq!(io.sent[1].len(),6);assert_eq!(io.sent[0][0].data,7);
    for fail in [1,2] {
        let _=reset();register_clients(true,true);let mut io=RscIo::new();let guard=Guard::healthy();
        let modem=load_on(&mut io,Load::ModemLoadOn,&guard).unwrap();let mut rsc=new_rsc(&io,&db);io.fail_batch=Some(fail);
        assert!(super::super::qcom_adsp_power::acquire(&mut io,&mut rsc,&db,&guard).is_err());
        assert!(rsc.poisoned());assert!(verify(&modem).is_err());assert_eq!(rsc.completed(),(fail-1)as u64);
        assert!(!rsc.pending().is_empty());
        assert!(io.sent.iter().flatten().all(|command|command.data!=0),"power failure sent an off vote");
    }
}
#[test]
fn actual_adsp_power_guard_preflight_and_atomic_policy_do_not_mutate() {
    let bus=reset();register_clients(false,true);let bytes=database();let db=Database::parse(&bytes).unwrap();
    let mut io=RscIo::new();let mut rsc=new_rsc(&io,&db);let guard=Guard{fail_at:Some(1),..Guard::healthy()};
    assert!(matches!(super::super::qcom_adsp_power::acquire(&mut io,&mut rsc,&db,&guard),Err(Error::TimedOut)));
    assert!(io.writes.is_empty());assert!(bus.lock().writes.is_empty());
    let plan=qcom_audio::power::Plan::prepare(&db).unwrap();let mut ledger=Ledger::new();
    ledger.register_bcm(db.find("ACV").unwrap(),BcmEncoding::EnableMask(4)).unwrap();
    assert!(plan.register_boot_policy(&db,&mut ledger).is_err());assert_eq!(ledger.entries().len(),1);assert_eq!(ledger.entries()[0].retained,0x20000004);
}

#[test]
fn actual_mss_power_then_adsp_power_reverify_both_private_receipts() {
    let bus=reset();let data=std::fs::read(std::env::var("ADSP_TEST_DTB").unwrap()).unwrap();let tree=fdt::Fdt::new(&data).unwrap();
    super::super::qcom_mss_power::register(&tree).unwrap();super::super::qcom_adsp_power::register(&tree).unwrap();
    let bytes=database();let db=Database::parse(&bytes).unwrap();let mut io=RscIo::new();let mut rsc=new_rsc(&io,&db);let guard=Guard::healthy();
    io.required_client=Some(Load::ModemLoadOn);
    let modem=super::super::qcom_mss_power::acquire(&mut io,&mut rsc,&db,&guard).unwrap();
    assert_eq!(rsc.completed(),1);modem.verify_held().unwrap();
    io.required_client=Some(Load::AdspLoadOn);
    let audio=super::super::qcom_adsp_power::acquire(&mut io,&mut rsc,&db,&guard).unwrap();
    assert_eq!(rsc.completed(),3);modem.verify_held().unwrap();audio.verify_held().unwrap();
    assert_eq!(bus.lock().factories,1);assert_eq!(io.sent.iter().map(|b|b.len()).collect::<Vec<_>>(),[4,2,6]);
    // A shared link failure invalidates both actual private power receipts.
    bus.lock().words[0x14/4]=DOWN;
    assert!(modem.verify_held().is_err());assert!(audio.verify_held().is_err());
}
