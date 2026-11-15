use super::{account, policy::*};
use dross_abi::{Error, dma};
use std::{collections::BTreeMap, sync::{Arc, Mutex}};

pub(crate) struct Device {
    config: BTreeMap<u16, Vec<u32>>,
    config_ids:BTreeMap<u16,usize>,
    dart: Vec<u32>, port: Vec<u32>,
    now: u64, reverse: bool, expired: bool, power: bool,
    clock_step:u64,late_case:Option<usize>,dart_zero_reads:usize,read_trace:Vec<Register>,sticky:Option<(u16,u32)>,mutate_store:Option<usize>,
    reads: usize, writes: Vec<(Register, u32)>, ptes: Vec<(u64, usize, u64)>,
    cold_boundary:Option<(usize,u8)>, cold_fault:bool, cold_busy:bool, cold_expire_store:Option<usize>, cold_callback:Option<(usize,Arc<dyn Fn()+Send+Sync>)>,
    fail_store: Option<usize>, fail_table: Option<usize>, table_calls: usize,
    death_store: Option<(usize, Arc<Lease>)>,
    link_stuck: bool,
    port_reset_ignored: bool,
    reset_silent: bool,
}
impl Device {
    fn new() -> Self {
        let mut config = BTreeMap::new();
        for (rid,id,command) in [(0,0x100c106b,2),(0x100,0x443314e4,2),(0x101,0x5f7114e4,0)] {
            let mut words=vec![0;1024];words[0]=id;words[1]=command;
            if rid==0 {words[1]|=0x10<<16;words[3]=1<<16;words[6]=0x10100;words[8]=0xc100c000;words[9]=0x1fff1;words[13]=0x40;words[0x40/4]=0x00420010;}
            if rid!=0{words[1]|=0x10<<16;words[13]=0x40;words[0x40/4]=0x00020010;}
            if rid==0x100 {words[3]=1<<23;words[4..8].copy_from_slice(&[0xc1000004,0,0xc0000004,0]);}
            config.insert(rid,words);
        }
        let mut dart=vec![0;4096];dart[..4].copy_from_slice(&J413.params);
        for sid in 0..16 {dart[0x1000/4+sid]=1;}
        dart[0x80/4]=0x30b;dart[0x100/4]=0xf00000;dart[0x170/4]=0x1dfff677;
        let mut port=vec![0;1024];for(o,v)in[(0x800,1),(0x804,1),(0x814,1),(0x208,1)]{port[o/4]=v}
        port[(0x828+17*4)/4]=1;port[(0x828+18*4)/4]=2;
        Self{config,config_ids:BTreeMap::new(),dart,port,now:1,reverse:false,expired:false,power:true,clock_step:1,late_case:None,dart_zero_reads:0,read_trace:vec![],sticky:None,mutate_store:None,reads:0,writes:vec![],ptes:vec![],cold_boundary:None,cold_fault:false,cold_busy:false,cold_expire_store:None,cold_callback:None,fail_store:None,fail_table:None,table_calls:0,death_store:None,link_stuck:false,port_reset_ignored:false,reset_silent:false}
    }
}
pub(crate) struct Memory { pa:u64,size:u64,contiguous:bool,_charge:account::Charge }
pub(crate) struct Table { pa:u64,index:usize,_charge:account::Charge }
pub(crate) struct Cpu { device:Arc<Mutex<Device>>, account:Arc<account::Account>, next:u64 }
impl Backend for Cpu {
    type Memory=Arc<Memory>;type Table=Table;type Charge=account::Charge;
    fn now(&mut self)->u64{let mut d=self.device.lock().unwrap();let step=d.clock_step;d.now+=step;if d.reverse&&d.now>100{0}else if d.expired{u64::MAX-1}else{d.now}}
    fn read(&mut self,r:Register)->Result<u32,Error>{
        let mut d=self.device.lock().unwrap();d.reads+=1;d.read_trace.push(r);
        if let Some((at,kind))=d.cold_boundary{if d.reads==at{match kind{
            0=>return Err(Error::TimedOut),1=>d.expired=true,2=>d.reverse=true,
            3=>d.cold_fault=true,4=>d.power=false,_=>unreachable!()
        }}}
        if let Register::Config(rid,0)=r{
            if rid>0x101{if let Some((offset,bits))=d.sticky{d.config.get_mut(&0).unwrap()[offset as usize/4]|=bits;}}
            *d.config_ids.entry(rid).or_default()+=1;
        }
        let value=match r{Register::Power(_)=>if d.power{255}else{0},Register::Port(o)=>d.port[o as usize/4],Register::Dart(o)=>d.dart[o as usize/4],Register::Config(r,o)=>d.config.get(&r).map_or(u32::MAX,|v|v[o as usize/4])};
        if r==Register::Dart(0){d.dart_zero_reads+=1;if d.dart_zero_reads==1{if let Some(case)=d.late_case{match case{
            0=>d.config.get_mut(&0).unwrap()[0x1c/4]^=1<<29,
            1=>d.config.get_mut(&0).unwrap()[0x1c/4]^=1<<30,
            2=>d.config.get_mut(&0).unwrap()[1]|=4,
            3=>d.config.get_mut(&0).unwrap()[8]^=1,
            4=>d.port[0x124/4]=1,
            5=>d.config.get_mut(&0x100).unwrap()[0]=0x123414e4,
            6=>{let mut w=vec![0;1024];w[0]=0x123414e4;d.config.insert(0x1ff,w);},
            7=>d.config.get_mut(&0).unwrap()[0x68/4]=0x20,
            _=>panic!("late fixture")
        }}}}
        Ok(value)
    }

    fn store(&mut self,r:Register,value:u32)->Result<(),Error>{let mut d=self.device.lock().unwrap();let n=d.writes.len();d.writes.push((r,value));let Register::Dart(o)=r else{panic!("no PCIe/PMGR/IRQ writes")};match o{0xc20=>d.dart[0xc00/4]&=!value,0xc00=>d.dart[0xc00/4]|=value,_=>d.dart[o as usize/4]=value};if o==0x80 && d.cold_busy { d.dart[0x80/4]|=1<<31; } if d.cold_expire_store==Some(n){d.expired=true;}if let Some((at,lease))=&d.death_store{if *at==n{lease.close()}}if d.mutate_store==Some(n){d.dart[0x1000/4+15]=2;}if let Some((at,callback))=&d.cold_callback{if *at==n{callback()}}if d.fail_store==Some(n){Err(Error::TimedOut)}else{Ok(())}}
    fn released_store(&mut self,r:Register,value:u32)->Result<(),Error>{
        let mut d=self.device.lock().unwrap();let n=d.writes.len();d.writes.push((r,value));
        if d.fail_store==Some(n){return Err(Error::TimedOut)}
        match r{
            Register::Config(0,4)=>{let w=&mut d.config.get_mut(&0).unwrap()[1];*w=*w&0xffff_0000|value&0xffff}
            // A secondary bus reset raises the port's link-down event when it is released, unless this link does not.
            Register::Config(0,0x3c)=>{let w=&mut d.config.get_mut(&0).unwrap()[0x3c/4];let was=*w;*w=value;if was&(1<<22)!=0&&value&(1<<22)==0&&!d.link_stuck{d.port[0x100/4]|=1<<14}}
            Register::Config(0,o)=>d.config.get_mut(&0).unwrap()[o as usize/4]=value,
            // The root port held in reset loses its bus numbers and windows (run 22), unless its reset does not hold.
            // Holding it takes the link down: the link-status bit clears (no event on this model).
            Register::Port(0x814)=>{if value==0&&!d.port_reset_ignored{d.port[0x814/4]=0;if !d.reset_silent{d.port[0x208/4]&=!1};let c=d.config.get_mut(&0).unwrap();c[6]=0;c[8]=0;c[9]=0;}else if value==1{d.port[0x814/4]=1;d.port[0x208/4]|=1}}
            // PORT_INTSTAT is write-one-to-clear; stopping a trained link raises its link-down event.
            Register::Port(0x100)=>d.port[0x100/4]&=!value,
            // Stopping training does not take a trained link down (run 277).
            Register::Port(0x80)=>d.port[0x80/4]=value,
            Register::Port(o)=>d.port[o as usize/4]=value,
            Register::Dart(0x80)=>{}
            Register::Dart(o)=>d.dart[o as usize/4]=value,
            _=>panic!("release store {r:?}"),
        }
        Ok(())
    }
    fn metadata(&mut self,bytes:u64)->Result<Self::Charge,Error>{self.account.reserve(bytes)}
    fn cold_prepare(&mut self,_:&ColdContext,not_before:u64)->Result<u64,Error>{Ok(not_before)}
    fn cold_store(&mut self,_:&ColdContext,r:Register,v:u32,not_before:u64)->Result<u64,Error>{self.store(r,v)?;Ok(not_before)}
    fn cold_finish(&mut self,_:&ColdContext,not_before:u64)->Result<u64,Error>{Ok(not_before)}
    fn table(&mut self,index:usize,ceiling:u64)->Result<Table,Error>{let mut d=self.device.lock().unwrap();let n=d.table_calls;d.table_calls+=1;if d.fail_table==Some(n){return Err(Error::NoMemory)}let pa=self.next;self.next+=GRANULE;assert!(pa+GRANULE<=ceiling);Ok(Table{pa,index,_charge:self.account.reserve(GRANULE)?})}
    fn table_index(t:&Table)->usize{t.index}fn table_physical(t:&Table)->u64{t.pa}
    fn pte(&mut self,t:&Table,index:usize,value:u64){assert!(index<2048);self.device.lock().unwrap().ptes.push((t.pa,index,value));}
    fn externally_blocked(&self)->bool{self.device.lock().unwrap().cold_fault}
    fn barrier(&mut self){}
    fn contiguous(m:&Arc<Memory>,offset:u64,length:u64)->Option<u64>{if !m.contiguous||offset.checked_add(length)?>m.size{return None}m.pa.checked_add(offset)}
}
pub(crate) fn make()->(Engine<Cpu>,Arc<Mutex<Device>>,Arc<account::Account>,Arc<Lease>){let d=Arc::new(Mutex::new(Device::new()));let a=account::Account::new(32<<20);let lease=Arc::new(Lease::new(7,1));(Engine::new(Cpu{device:d.clone(),account:a.clone(),next:0x800100000},J413),d,a,lease)}
pub(crate) fn memory(a:&Arc<account::Account>,pa:u64,size:u64)->Arc<Memory>{Arc::new(Memory{pa,size,contiguous:true,_charge:a.reserve(size).unwrap()})}

#[test]fn actual45_inactive_contexts_are_preserved_and_only_owned_sid_is_installed(){let(mut e,d,_,l)=make();let before=d.lock().unwrap().config.clone();e.claim(&l).unwrap();assert_eq!(e.phase(),Phase::Active);let d=d.lock().unwrap();assert_eq!(d.config,before);assert_eq!(d.dart[0xc00/4],1);assert!(d.dart[0x1004/4..0x1040/4].iter().all(|v|*v==1));assert!(d.dart[0x1404/4..0x1440/4].iter().all(|v|*v==0));assert_eq!(d.port[(0x828+17*4)/4],1);assert_eq!(d.port[(0x828+18*4)/4],2);assert!(d.writes.iter().all(|(r,_)|matches!(r,Register::Dart(0x80|0xc00|0xc20|0x1000|0x1400))));}
#[test]fn mapping_holds_actual_account_and_memory_through_close_unmap_and_engine_drop(){let(mut e,d,a,l)=make();e.claim(&l).unwrap();let m=memory(&a,0x800800000,GRANULE);let weak=Arc::downgrade(&m);e.map(&l,m.clone(),0,GRANULE,GRANULE,dma::READ).unwrap();drop(m);assert!(weak.upgrade().is_some());assert_eq!(e.unmap(&l),Err(Error::NotSupported));assert_eq!(e.counts(),(2,1,GRANULE));assert!(d.lock().unwrap().ptes.iter().any(|(_,_,v)|v&5==5));l.close();e.seal(&l);assert_eq!(e.phase(),Phase::Sealed);let charged=a.stats()[0];drop(e);assert!(weak.upgrade().is_some());assert_eq!(a.stats()[0],charged);}
#[test]fn every_first_transaction_store_failure_retains_without_restart(){for n in 0..initial_store_count(){let(mut e,d,a,l)=make();d.lock().unwrap().fail_store=Some(n);assert!(e.claim(&l).is_err());assert_eq!(e.phase(),Phase::Sealed);assert!(a.stats()[0]>=METADATA_BYTES+GRANULE);assert_eq!(e.claim(&l),Err(Error::Busy));}}
#[test]fn unpublished_root_allocation_failure_returns_all_credits_without_store(){let(mut e,d,a,l)=make();d.lock().unwrap().fail_table=Some(0);assert_eq!(e.claim(&l),Err(Error::NoMemory));assert_eq!(a.stats()[0],0);assert!(d.lock().unwrap().writes.is_empty());}
#[test]fn invalid_input_or_foreign_owner_cannot_poison_live_owner(){let(mut e,d,a,l)=make();e.claim(&l).unwrap();let m=memory(&a,0x800800000,GRANULE);let before=d.lock().unwrap().writes.len();for other in[Lease::new(8,1),Lease::new(7,2)]{assert_eq!(e.map(&other,m.clone(),0,GRANULE,GRANULE,3),Err(Error::AccessDenied));e.seal(&other);assert_eq!(e.phase(),Phase::Active)}for(iova,len)in[(0,GRANULE),(MSI_START,GRANULE),(MSI_START-GRANULE,2*GRANULE),(u64::MAX-GRANULE+1,GRANULE)]{assert_eq!(e.map(&l,m.clone(),0,len,iova,3),Err(Error::InvalidArgs));}assert_eq!(e.phase(),Phase::Active);assert_eq!(d.lock().unwrap().writes.len(),before);e.map(&l,m,0,GRANULE,GRANULE,3).unwrap();}
#[test]fn death_before_claim_performs_no_allocation_or_hardware_store(){let(mut e,d,a,l)=make();l.close();assert_eq!(e.claim(&l),Err(Error::AccessDenied));assert_eq!(a.stats()[0],0);assert!(d.lock().unwrap().writes.is_empty());}
#[test]fn death_during_every_initial_store_is_repaired_and_retains(){for n in 0..initial_store_count(){let(mut e,d,a,l)=make();d.lock().unwrap().death_store=Some((n,l.clone()));assert!(e.claim(&l).is_err());assert_eq!(e.phase(),Phase::Sealed);assert!(a.stats()[0]>=METADATA_BYTES+GRANULE);let d=d.lock().unwrap();assert_eq!(d.dart[0xc00/4]&1,0);assert_eq!(d.dart[0x1000/4],0);}}
#[test]fn foreign_sid_lock_geometry_and_valid_fault_fail_before_any_store(){for case in 0..6{let(mut e,d,a,l)=make();{let mut d=d.lock().unwrap();match case{0=>d.dart[0xc00/4]=1<<15,1=>d.dart[0x1000/4+15]=2,2=>d.dart[0x1400/4+15]=1,3=>d.dart[0x208/4]=1,4=>d.dart[2]^=1<<24,_=>d.dart[0x100/4]|=1<<31}}assert!(e.claim(&l).is_err());assert!(d.lock().unwrap().writes.is_empty());assert_eq!(a.stats()[0],0);}}
#[test]fn unknown_function_ari_virtualization_or_enabled_message_never_admits(){for case in 0..8{let(mut e,d,_,l)=make();{let mut d=d.lock().unwrap();match case{0=>{d.config.insert(0x102,vec![0;1024]);},1=>d.config.get_mut(&0).unwrap()[0x68/4]=0x20,2=>{let w=d.config.get_mut(&0x100).unwrap();w[1]|=0x10<<16;w[13]=0x40;w[0x40/4]=0x00010005;},3=>{let w=d.config.get_mut(&0x100).unwrap();w[0x100/4]=0x00010010;w[0x108/4]=1;},4=>{let w=d.config.get_mut(&0x101).unwrap();w[0x100/4]=0x0001000f;w[0x104/4]=0x80000000;},5=>{let w=d.config.get_mut(&0x101).unwrap();w[0x100/4]=0x00010013;w[0x104/4]=1;},6=>{let w=d.config.get_mut(&0x101).unwrap();w[0x100/4]=0x0001001b;w[0x104/4]=1<<16;},_=>d.config.get_mut(&0x100).unwrap()[3]=0}}assert!(e.claim(&l).is_err());assert!(d.lock().unwrap().writes.is_empty());}}
#[test]fn capability_cycles_and_unreadable_extended_space_stop_bounded(){for case in 0..3{let(mut e,d,_,l)=make();{let mut d=d.lock().unwrap();match case{0=>d.config.get_mut(&0).unwrap()[0x40/4]|=0x4000,1=>d.config.get_mut(&0x100).unwrap()[0x100/4]=0x10010001,_=>d.config.get_mut(&0x100).unwrap()[0x100/4]=u32::MAX}}assert!(e.claim(&l).is_err());assert!(d.lock().unwrap().reads<100000);assert!(d.lock().unwrap().writes.is_empty());}}

fn initial_store_count()->usize{let(mut e,d,_,l)=make();e.claim(&l).unwrap();let count=d.lock().unwrap().writes.len();assert!(count>0);count}

pub(crate) fn io_counts(d:&Arc<Mutex<Device>>)->(usize,usize){let d=d.lock().unwrap();(d.reads,d.writes.len())}
pub(crate) fn disable_power(d:&Arc<Mutex<Device>>){d.lock().unwrap().power=false}
/// What a running Wi-Fi owner leaves behind: bus mastering on at the root port, the port's MSI set up and its
/// function's RID2SID route valid.
pub(crate) fn owner_ran(d:&Arc<Mutex<Device>>){let mut d=d.lock().unwrap();d.port[0x80/4]=1;d.config.get_mut(&0).unwrap()[1]|=4;d.port[0x124/4]=1;d.port[0x128/4]=0xfffff000;d.port[0x168/4]=0xfffff000;d.port[(0x828+3*4)/4]=0x8000_0100;}
/// The root port, the port registers and the owned SID as at the first claim (`Device::new`).
/// Link training still runs (the release has not taken the link down).
pub(crate) fn link_trained(d:&Arc<Mutex<Device>>)->bool{d.lock().unwrap().port[0x80/4]&1!=0}
/// A secondary bus reset raises no link-down event on this link.
pub(crate) fn link_stuck(d:&Arc<Mutex<Device>>){d.lock().unwrap().link_stuck=true}
/// Clearing PORT_PERST_OFF does not hold the root port in reset.
pub(crate) fn port_reset_ignored(d:&Arc<Mutex<Device>>){d.lock().unwrap().port_reset_ignored=true}
/// The root port's reset holds, but the link shows neither an event nor its status bit clearing.
pub(crate) fn reset_silent(d:&Arc<Mutex<Device>>){d.lock().unwrap().reset_silent=true}
/// What the next owner's cold path does before it claims: the root port's memory space on again (COMMAND 2).
pub(crate) fn next_owner_cold_path(d:&Arc<Mutex<Device>>){let mut d=d.lock().unwrap();let w=&mut d.config.get_mut(&0).unwrap()[1];*w=*w&0xffff_0000|2;}
pub(crate) fn released_to_baseline(d:&Arc<Mutex<Device>>)->bool{let d=d.lock().unwrap();if d.port[0x80/4]&1!=0||d.port[0x100/4]&(1<<14)!=0||d.port[0x814/4]!=1{return false}
 {let c=&d.config[&0];if c[6]!=0x10100||c[8]!=0xc100c000||c[9]!=0x1fff1||c[0x3c/4]&(1<<22)!=0{return false}}let mut routes=vec![0;64];routes[17]=1;routes[18]=2;
 d.config[&0][1]&0xffff==0&&[0x124,0x128,0x168].iter().all(|o|d.port[o/4]==0)&&(0..64).all(|i|d.port[(0x828+i*4)/4]==routes[i])
 &&d.dart[0xc00/4]&1==0&&d.dart[0x1000/4]==1&&d.dart[0x1400/4]==0}
pub(crate) fn fail_store_after(d:&Arc<Mutex<Device>>,more:usize){let mut d=d.lock().unwrap();d.fail_store=Some(d.writes.len()+more)}

fn translated(d:&Device,iova:u64)->Option<(u64,bool,bool)>{
 let root=((d.dart[0x1400/4]&!1)as u64)<<12;
 let latest=|pa:u64,index:usize|d.ptes.iter().rev().find(|(p,i,_)|*p==pa&&*i==index).map(|(_,_,v)|*v).unwrap_or(0);
 let branch=latest(root,(iova>>25)as usize);if branch&1==0{return None}
 let mask=((1u64<<38)-1)&!0x3ff;
 let leaf=latest((branch&mask)<<4,(iova>>14&2047)as usize);if leaf&1==0{return None}
 Some((((leaf&mask)<<4)|(iova&(GRANULE-1)),leaf&8==0,leaf&4==0))
}
#[test]fn actual_pte_walk_exposes_only_owned_granules_across_child_boundary(){
 let(mut e,d,a,l)=make();e.claim(&l).unwrap();let base=0x800800000;
 e.map(&l,memory(&a,base,2*GRANULE),0,2*GRANULE,(1<<25)-GRANULE,dma::READ).unwrap();
 let d=d.lock().unwrap();for at in [0,4095,4096,GRANULE-1,GRANULE,2*GRANULE-1]{assert_eq!(translated(&d,(1<<25)-GRANULE+at),Some((base+at,true,false)))}
 for at in [0,GRANULE,(1<<25)-2*GRANULE,(1<<25)+GRANULE,MSI_START]{assert_eq!(translated(&d,at),None)}
}
#[test]fn post_pte_flush_failure_retains_memory_tables_and_account_after_error(){
 let(mut e,d,a,l)=make();e.claim(&l).unwrap();let m=memory(&a,0x800800000,GRANULE);let weak=Arc::downgrade(&m);
 {let mut d=d.lock().unwrap();d.fail_store=Some(d.writes.len());}
 assert!(e.map(&l,m,0,GRANULE,GRANULE,3).is_err());assert_eq!(e.phase(),Phase::Sealed);assert!(weak.upgrade().is_some());
 let credit=a.stats()[0];drop(e);assert!(weak.upgrade().is_some());assert_eq!(a.stats()[0],credit);
}
#[test]fn mapped_byte_limit_and_overlap_fail_without_new_exposure_or_poison(){
 let(mut e,d,a,l)=make();e.claim(&l).unwrap();e.map(&l,memory(&a,0x800800000,MAX_MAPPED),0,MAX_MAPPED,GRANULE,3).unwrap();
 let m=memory(&a,0x802000000,GRANULE);let before=d.lock().unwrap().ptes.len();
 assert_eq!(e.map(&l,m,0,GRANULE,2*GRANULE,3),Err(Error::NoResources));assert_eq!(e.phase(),Phase::Active);assert_eq!(d.lock().unwrap().ptes.len(),before);
}
#[test]fn owned_contiguous_pa_width_and_noncontiguous_backing_are_required(){
 for(pa,contiguous)in[((1<<36)-GRANULE,true),(1<<36,true),(0x800800001,true),(0x800800000,false)]{
  let(mut e,d,a,l)=make();e.claim(&l).unwrap();let m=Arc::new(Memory{pa,size:2*GRANULE,contiguous,_charge:a.reserve(2*GRANULE).unwrap()});let before=d.lock().unwrap().ptes.len();
  assert_eq!(e.map(&l,m,0,2*GRANULE,GRANULE,3),Err(Error::InvalidArgs));assert_eq!(e.phase(),Phase::Active);assert_eq!(d.lock().unwrap().ptes.len(),before);
 }
}
#[test]fn algorithm_checks_every_sid_enable_bank_without_first_word_shortcut(){
 let(_,d,a,l)=make();let profile=Profile{params:[J413.params[0],J413.params[1],J413.params[2],0x00400040]};
 let mut e=Engine::new(Cpu{device:d.clone(),account:a.clone(),next:0x800100000},profile);
 {let mut d=d.lock().unwrap();d.dart[..4].copy_from_slice(&profile.params);for sid in 0..64{d.dart[0x1000/4+sid]=1}d.dart[0xc04/4]=1<<31;}
 assert!(e.claim(&l).is_err());assert!(d.lock().unwrap().writes.is_empty());assert_eq!(a.stats()[0],0);
}
#[test]fn regressing_or_unrepresentable_absolute_clock_never_publishes(){
 for reverse in [false,true]{let(mut e,d,a,l)=make();{let mut d=d.lock().unwrap();d.reverse=reverse;d.expired=!reverse;}
 assert_eq!(e.claim(&l),Err(Error::TimedOut));assert!(d.lock().unwrap().writes.is_empty());assert_eq!(a.stats()[0],0);}
}

#[test]fn complete_rid_inventory_observes_all_256_slots_and_ambiguous_absence_rejects(){
 let(mut e,d,_,l)=make();e.claim(&l).unwrap();for rid in 0x100..=0x1ff{assert!(d.lock().unwrap().config_ids.get(&rid).copied().unwrap_or(0)>=2,"RID {rid:x}")}
 for value in [0,0xffff0000,0x123414e4]{let(mut e,d,_,l)=make();let mut unknown=vec![0;1024];unknown[0]=value;d.lock().unwrap().config.insert(0x1ff,unknown);assert!(e.claim(&l).is_err());assert!(d.lock().unwrap().writes.is_empty());}
}
#[test]fn known_capability_bodies_cannot_alias_another_header(){
 for extended in [false,true]{let(mut e,d,_,l)=make();{let mut d=d.lock().unwrap();let w=d.config.get_mut(&0).unwrap();if extended{w[0x100/4]=0x10410010;w[0x104/4]=0x00010001;}else{w[0x40/4]|=0x4400;w[0x44/4]=5;}}
 assert!(e.claim(&l).is_err());assert!(d.lock().unwrap().writes.is_empty());}
}

pub(crate) fn diagnostic_setup(case:usize)->(Cpu,Arc<Mutex<Device>>,Arc<account::Account>){
 let(_,d,a,_)=make();{let mut h=d.lock().unwrap();match case{
  1=>h.sticky=Some((4,1<<29)),2=>h.sticky=Some((0x1c,1<<29)),
  3=>{h.config.get_mut(&0).unwrap()[1]|=1<<29;h.sticky=Some((4,1<<29));},
  4=>h.dart[0x100/4]|=1<<31,5=>h.dart[0xc00/4]=2,6=>h.dart[0x208/4]=1,
  7=>h.port[0x124/4]=1,8=>h.config.get_mut(&0).unwrap()[0x68/4]=0x20,
  9=>h.config.get_mut(&0x100).unwrap()[0x40/4]=0x10005,
  10=>h.config.get_mut(&0).unwrap()[8]^=1,11=>h.mutate_store=Some(6),12=>h.fail_store=Some(0),13=>h.reverse=true,
  14=>{h.config.insert(0x1ff,vec![0;1024]);},_=>{}
 }}(Cpu{device:d.clone(),account:a.clone(),next:0x800100000},d,a)
}
pub(crate) fn diagnostic_observed(d:&Arc<Mutex<Device>>)->(Vec<Register>,Vec<(Register,u32)>,Vec<u32>,u64){let d=d.lock().unwrap();(d.read_trace.clone(),d.writes.clone(),d.dart.clone(),d.now)}

pub(crate) fn late_setup(case:usize)->(Cpu,Arc<Mutex<Device>>,Arc<account::Account>){let(cpu,d,a)=diagnostic_setup(if case<2{2}else{0});d.lock().unwrap().late_case=Some(case);(cpu,d,a)}
pub(crate) fn set_clock_step(d:&Arc<Mutex<Device>>,step:u64){d.lock().unwrap().clock_step=step}
pub(crate) fn secondary_status(d:&Arc<Mutex<Device>>)->u32{d.lock().unwrap().config[&0][0x1c/4]}
pub(crate) fn cpu_for(device:Arc<Mutex<Device>>,account:Arc<account::Account>)->Cpu{Cpu{device,account,next:0x800100000}}
pub(crate) fn set_fault(device:&Arc<Mutex<Device>>,error:u32){device.lock().unwrap().dart[0x100/4]=error}

pub(crate) fn set_error_mask(device:&Arc<Mutex<Device>>,mask:u32){device.lock().unwrap().dart[0x104/4]=mask}
pub(crate) fn error_mask(device:&Arc<Mutex<Device>>)->u32{device.lock().unwrap().dart[0x104/4]}

#[path="cold_tests.rs"] mod cold_tests;
#[path="cold_bridge_tests.rs"]pub(crate) mod cold_bridge_tests;

/// J413's PCIe host as its device tree gives it (bootstrap_tests checks the tree yields exactly this).
pub(crate) fn j413_geometry()->crate::board::layout::Geometry{
 crate::board::layout::Geometry{pmgr:0x23b700000,ecam:0x690000000,rc:0x680000000,port:0x681000000,dart:(0x681008000,0x4000),
  dart_irq:782,port_irq:781,msi:(793,32),bus:1}
}
