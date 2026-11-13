use crate::{aic_source::SioFaultSource, native_bus::HOOK, sio::{control::Controller, core::*}};
use dross_abi::{rights,sio_admac_deny as abi};

struct Rig { power: Box<[u32]>, gpio: Box<[u32]>, dart: Box<[u32]>, aic: Box<[u32]> }
impl Rig {
    fn new() -> Self {
        let mut r=Self { power:vec![0;1024].into_boxed_slice(),gpio:vec![0;1024].into_boxed_slice(),dart:vec![0;2048].into_boxed_slice(),aic:vec![0;0x8000/4].into_boxed_slice() };
        let v=crate::tests::original();
        for (i,o) in [0x120,0x1b0,0x1b8,0x208,0x210,0x218,0x2b0,0x1c0,0x2a8].into_iter().enumerate() {r.power[o/4]=v[i];}
        r.gpio[88]=v[9];
        for (o,v) in [0,4,8,12,0x80,0x100,0x104,0x170,0x174,0x200,0x208,0xc00].into_iter().zip(&v[10..22]) {r.dart[o/4]=*v;}
        r.dart[0x1000/4..0x1040/4].copy_from_slice(&v[22..38]);
        r.dart[0x1400/4..0x1440/4].copy_from_slice(&v[38..]);
        // Model initialization masks all AIC sources; software state is clear.
        r.aic[0x3100/4..0x3180/4].fill(u32::MAX);
        r
    }
    fn level(&self)->u64 {self.aic.as_ptr() as u64+0x3200+24*4}
    fn raise(&mut self) {self.aic[(0x3200+24*4)/4]|=2;}
    // Model only the ERROR_DISABLE -> AIC signal suppression relation. This
    // does not assert how masked errors affect the hardware ERROR_FLAG.
    fn reported_fault(&mut self, bits: u32) {
        if bits & !self.dart[0x104/4] != 0 { self.raise(); }
    }
    fn event(&self)->u32 {
        let mask=self.aic[(0x3100+24*4)/4];
        if self.aic[(0x3200+24*4)/4]&!mask&2!=0 {0x10000|769} else {0}
    }
    fn io(&self,l:&'static FaultLatch)->impl Io+use<> {
        crate::native_test::coupled(self.power.as_ptr() as u64,self.gpio.as_ptr() as u64,self.dart.as_ptr() as u64,
            SioFaultSource::new(self.aic.as_ptr() as u64,0x8000,1024,896).unwrap(),l)
    }
}
fn owner()->(std::sync::Arc<crate::process::Process>,u32) {
    let p=crate::process::Process::new();
    let h=p.handles.lock().insert(crate::object::Entry::with_rights(crate::object::Object::Resource(std::sync::Arc::new(crate::resource::Resource {kind:crate::resource::Kind::SioAdmacDeny,base:abi::SCOPE,size:1})),rights::READ|rights::WRITE|rights::TRANSFER)).unwrap();
    (p,h)
}
#[test]
fn actual_masked_level_path_catches_preclaim_final_audit_and_query_faults() {
    for stage in 0..5 {
        let mut r=Rig::new();
        let l=Box::leak(Box::new(FaultLatch::new()));
        let c=Controller::new(r.io(l),l); let (p,h)=owner();
        if stage==0 {r.raise();assert_eq!(r.event(),0);assert!(c.request(&p,h,abi::CLAIM,0).is_err());continue;}
        let e=c.request(&p,h,abi::CLAIM,0).unwrap();
        let trigger=r.dart.as_ptr() as u64+if stage==1 {0x174} else {0x143c};
        let level=r.level(); let mut matches=0;
        if stage<=2 {
            HOOK.with(|h| *h.borrow_mut()=Some(Box::new(move |write,at| {
                if !write && at==trigger {matches+=1;if matches==3 {dross_abi::io::write32(level,2);}}
            })));
        }
        let mut ready=false;
        for _ in 0..250 {
            match c.request(&p,h,abi::ADVANCE,e) {
                Ok(phase) if phase==Phase::DenyRetained as u64=>{ready=true;break;},
                Ok(_)=>{}, Err(_)=>break,
            }
        }
        HOOK.with(|h|*h.borrow_mut()=None);
        if stage<=2 { assert!(!ready,"fault after final ERROR/FAR/TTBR samples must suppress receipt"); }
        else { assert!(ready);r.raise(); }
        assert_eq!(r.event(),0,"masked source never reaches event dispatcher");
        let s=c.query(&p,h,e).unwrap();
        assert_eq!(s.phase,Phase::FaultRetained as u64);assert_eq!(s.irq_source,769);assert_eq!(s.irq_seen,1);
        // Lowering the modeled line cannot erase the first observation or reopen source.
        r.aic[(0x3200+24*4)/4]=0;
        let s2=c.query(&p,h,e).unwrap();assert_eq!(s2.phase,s.phase);assert_eq!(s2.irq_at_ns,s.irq_at_ns);
        assert_eq!(s2.irq_duplicate,0);
        assert_eq!(r.aic[(0x3100+24*4)/4],u32::MAX);
        assert_eq!(r.aic[(0x3100+23*4)/4],u32::MAX); // 760 remains masked.
    }
}
#[test]
fn actual_native_pre_post_observation_covers_every_raw_action() {
    for action in 0..8 {
        for post in [false,true] {
            let mut r=Rig::new();let l=Box::leak(Box::new(FaultLatch::new()));let mut io=r.io(l);
            let level=r.level();let mut reads=0;
            if post {HOOK.with(|h|*h.borrow_mut()=Some(Box::new(move |_,at| {
                if at==level {reads+=1;if reads==1 {dross_abi::io::write32(level,2);}}
            })));} else {r.raise();}
            let result=match action {
                0=>io.read(Read::Power(0x120)).map(|_|()),1=>io.read(Read::Shutdown).map(|_|()),2=>io.read(Read::Dart(0x100)).map(|_|()),
                3=>io.store(Store::DenySid2),4=>io.store(Store::FlushSid2),5=>io.store(Store::EnableSid2Preserving{expected:0}),
                6=>io.barrier(Barrier::BeforeFlush),_=>io.barrier(Barrier::AfterFlush),
            };
            HOOK.with(|h|*h.borrow_mut()=None);
            assert!(result.is_err(),"action {action}, post {post}");assert!(l.pending());
            let image=r.dart.to_vec();assert!(io.store(Store::DenySid2).is_err());assert_eq!(&*r.dart,&*image);
        }
    }
}
#[test]
fn actual_aic_geometry_rejects_missing_source_and_reads_only_769() {
    let mut r=Rig::new();let base=r.aic.as_ptr() as u64;
    for (bytes,max,sources) in [(0x3263,1024,896),(0x8000,1023,896),(0x8000,1024,769),(0x8000,8192,896),(0x8000,1024,1025)] {assert!(SioFaultSource::new(base,bytes,max,sources).is_none());}
    let source=SioFaultSource::new(base,0x8000,1024,896).unwrap();
    r.aic[(0x3200+24*4)/4]=!2;assert!(!source.asserted());r.raise();assert!(source.asserted());assert_eq!(r.event(),0);
}

#[test]
fn disabled_dart_reporting_refuses_even_when_masked_aic_level_is_quiet() {
    for mask in (0..32).map(|bit| 1u32 << bit).chain([u32::MAX]) {
        let mut r=Rig::new();
        r.dart[0x104/4]=mask;
        r.reported_fault(mask);
        let source=SioFaultSource::new(r.aic.as_ptr() as u64,0x8000,1024,896).unwrap();
        assert!(!source.asserted());assert_eq!(r.event(),0);
        let before=r.dart.to_vec();
        let stores=std::rc::Rc::new(std::cell::Cell::new(0));let seen=stores.clone();
        HOOK.with(|h|*h.borrow_mut()=Some(Box::new(move |write,_| {if write {seen.set(seen.get()+1);}})));
        let l=Box::leak(Box::new(FaultLatch::new()));let c=Controller::new(r.io(l),l);let(p,h)=owner();
        let e=c.request(&p,h,abi::CLAIM,0).unwrap();
        let mut refused=false;
        for _ in 0..250 {
            if c.request(&p,h,abi::ADVANCE,e).is_err() {refused=true;break;}
        }
        let s=c.query(&p,h,e).unwrap();
        HOOK.with(|h|*h.borrow_mut()=None);
        assert!(refused,"quiet AIC cannot admit disabled DART reporting");
        assert_eq!(s.phase,Phase::FaultRetained as u64);
        assert_eq!(s.error,Fault::Admission as u64+1);
        assert_eq!(s.attempted_store,0);assert_eq!(stores.get(),0);
        assert_eq!(s.irq_seen,0);assert!(!l.pending());
        assert_eq!(&*r.dart,&*before,"including ERROR_MASK: no repair writes");
        // The same modeled fault is observable with reporting enabled.
        r.dart[0x104/4]=0;r.reported_fault(mask);assert!(source.asserted());
    }
}

#[test]
fn actual_native_postwake_sampler_reads944_words_without_stores_and_catches_masked_irq(){
    use crate::native_test::{fresh,empty_guard};
    for inject in [false,true] {
        let mut r=Rig::new();r.power[0x2a8/4]=0x2ff;r.dart[0x80/4]=0x102;r.dart[0x1008/4]=0;r.dart[0xc00/4]=4;
        let mut cached=crate::tests::original();cached[14]=0x102;cached[24]=0;cached[21]=4;
        let latch=Box::leak(Box::new(FaultLatch::new()));
        let mut io=crate::native_test::coupled(r.power.as_ptr() as u64,r.gpio.as_ptr() as u64,r.dart.as_ptr() as u64,
            SioFaultSource::new(r.aic.as_ptr() as u64,0x8000,1024,896).unwrap(),latch);
        let writes=std::rc::Rc::new(std::cell::Cell::new(0));let count=writes.clone();let trigger=r.dart.as_ptr() as u64+0x143c;let level=r.level();
        HOOK.with(|h|*h.borrow_mut()=Some(Box::new(move |write,at|{if write{count.set(count.get()+1);}if inject&&!write&&at==trigger{dross_abi::io::write32(level,2);}})));
        let bound=empty_guard::Bound::new(100,100_000_100,100).unwrap();let mut s=fresh::Watermark::new(bound,100);
        let result=s.capture(&mut io,&cached,||if latch.pending(){Err(empty_guard::Fault::Irq)}else{Ok(())});
        HOOK.with(|h|*h.borrow_mut()=None);assert_eq!(writes.get(),0);
        if inject {assert!(result.is_err());assert!(latch.pending());}else{assert_eq!(result.unwrap().loads,944);}
    }
}

#[test]
fn native_read_rechecks_deadline_and_floor_after_aic_before_selected_load(){
    use crate::native_test::{fresh,empty_guard::Fault};
    for late in [false,true] {
        let r=Rig::new();let l=Box::leak(Box::new(FaultLatch::new()));
        let mut io=crate::native_test::coupled(r.power.as_ptr() as u64,r.gpio.as_ptr() as u64,r.dart.as_ptr() as u64,
            SioFaultSource::new(r.aic.as_ptr() as u64,0x8000,1024,896).unwrap(),l);
        let reads=std::rc::Rc::new(std::cell::Cell::new(0));let count=reads.clone();let level=r.level();
        HOOK.with(|h|*h.borrow_mut()=Some(Box::new(move |write,at|{assert!(!write);if at==level {crate::time::CLOCK.with(|c|c.set(if late{1000}else{99}));}else{count.set(count.get()+1);}})));
        crate::time::CLOCK.with(|c|c.set(100));
        let result=fresh::ReadIo::read(&mut io,fresh::Register::Dart(0x1408),100,1000);
        HOOK.with(|h|*h.borrow_mut()=None);crate::time::CLOCK.with(|c|c.set(100));
        assert_eq!(result,Err(if late{Fault::Deadline}else{Fault::Clock}));assert_eq!(reads.get(),0);
    }
}
