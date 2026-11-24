// SPDX-License-Identifier: GPL-2.0-only
//! Fixed cold LOAD/Auth/host2-ready transaction, then one read-only APR core
//! query over the LPASS GLINK edge, then optionally one short speaker test
//! tone over the same channel (qcom_adsp_tone.rs).
use super::{qcom_adsp_prepare::{InitializedSession,StartCustody,Authenticated},qcom_adsp_irqs,qcom_mss_smem};
use crate::{memory::Memory,process::Process,resource::{Resource,Kind},account::Charge};
use alloc::{sync::Arc,vec::Vec};
use core::{cell::UnsafeCell,mem::ManuallyDrop,sync::atomic::{AtomicBool,Ordering}};
use dross_abi::Error;
use qcom_audio::{adsp::{Firmware},adsp_load::{self,Stager,Progress},adsp_smp2p::{self as edge,Receiver,Snapshot}};
/// R11 subsystem_restart wait_for_err_ready: 10 s (Linux qcom_q6v5_pas: 5 s).
const READY_BUDGET_NS:u64=10_000_000_000;
/// Stop polling this long before the lifecycle guard expires.
const END_MARGIN_NS:u64=100_000_000;
/// After the ready bit, keep watching fatal/watchdog/restart this long.
const WATCH_NS:u64=500_000_000;
/// Poll period: lets the DSP take the SMEM lock between our TOC reads.
const POLL_NS:u64=1_000_000;
/// Backstops if the clock stalls: polls, and spins per pause.
const MAX_POLLS:u32=20_000;
const PACE_SPINS:u32=2_000_000;
fn ms(ns:u64)->u64{ns/1_000_000}
fn pace(from:u64){pace_for(from,POLL_NS)}
fn pace_for(from:u64,period:u64){
    let until=from.saturating_add(period);
    for _ in 0..PACE_SPINS{if crate::time::now_ns()>=until{break}core::hint::spin_loop()}
}
struct Watch{polls:u32,transient:u32,last:Option<Snapshot>,ready_at:Option<u64>}
/// Compact peer item 443 state for the console.
struct Peer(Option<Snapshot>);
impl core::fmt::Display for Peer{
    fn fmt(&self,f:&mut core::fmt::Formatter<'_>)->core::fmt::Result{
        let Some(s)=self.0 else{return f.write_str("peer443 absent")};
        let Some(v)=s.slave_kernel else{return write!(f,"peer443 without slave-kernel, entries={} flags={:#x}",s.valid_entries,s.flags)};
        write!(f,"slave-kernel={:#x} (fatal={} ready={} handover={}) flags={:#x} features={:#x}",v,(v&edge::FATAL!=0) as u8,(v&edge::READY!=0) as u8,(v&edge::HANDOVER!=0) as u8,s.flags,s.features)
    }
}
use spin::Mutex;
struct Platform{mapping:crate::paging::adsp::Admission,irqs:qcom_adsp_irqs::Admission}
static PLATFORM:Mutex<Option<Platform>>=Mutex::new(None);
static ADMITTED:AtomicBool=AtomicBool::new(false);
static RETAINED:Mutex<Option<Arc<RunningSession>>>=Mutex::new(None);
pub(super) fn register(tree:&fdt::Fdt<'_>)->Result<(),Error>{
    #[cfg(feature="enchilada-slim-census")]
    if !tree.find_node("/chosen").is_some_and(|c|c.property("dross,enchilada-slim-census").is_some_and(|v|v.value==b"A6003-LPASS-NS1\0") && c.property("dross,native-probe-watchdog").is_some_and(|v|v.value.is_empty()) && c.property("dross,deadline-guard").is_none() && c.property("dross,usb-session-ms").is_none()){return Err(Error::AccessDenied)}
    #[cfg(feature="enchilada-slim-power")]
    if !tree.find_node("/chosen").is_some_and(|c|c.property("dross,enchilada-slim-power").is_some_and(|v|v.value==b"NGD1-QMI-v1\0")) || !tree.find_node("/soc/slim@171c0000").is_some_and(|n|n.compatible().is_some_and(|v|v.all().any(|s|s=="qcom,slim-ngd")) && n.property("cell-index").is_some_and(|p|p.value==1u32.to_be_bytes()) && n.property("reg").is_some_and(|p|p.value.starts_with(&[0x17,0x1c,0,0,0,2,0xc0,0]))){return Err(Error::AccessDenied)}
    #[cfg(feature="enchilada-wcn-census")]
    {
        if cfg!(feature="enchilada-slim-power") {return Err(Error::NotSupported)}
        let n=tree.find_node("/soc/slim@17240000").ok_or(Error::NotSupported)?;
        let w=tree.find_node("/soc/slim@17240000/wcn3990").ok_or(Error::NotSupported)?;
        if !tree.find_node("/chosen").is_some_and(|n|n.property("dross,enchilada-wcn-census").is_some_and(|p|p.value==b"WCN-HCI-NGD3-1\0")) ||
          !n.compatible().is_some_and(|v|v.all().any(|c|c=="qcom,slim-ngd")) || !n.property("reg").is_some_and(|p|p.value==[0x17,0x24,0,0,0,2,0xc0,0,0x17,0x20,0x40,0,0,2,0,0]) ||
          !n.property("cell-index").is_some_and(|p|p.value==3u32.to_be_bytes()) || !w.compatible().is_some_and(|v|v.all().any(|c|c=="qcom,btfmslim_slave")) ||
          !w.property("elemental-addr").is_some_and(|p|p.value==[0,1,0x20,2,0x17,2]) || !w.property("qcom,btfm-slim-ifd-elemental-addr").is_some_and(|p|p.value==[0,0,0x20,2,0x17,2]) {return Err(Error::NotSupported)}
    }
    let mapping=crate::paging::adsp::admit(tree)?;
    let irqs=qcom_adsp_irqs::admit(tree)?;
    let mut registry=PLATFORM.lock();
    if registry.is_some(){return Err(Error::Busy)}
    *registry=Some(Platform{mapping,irqs});ADMITTED.store(true,Ordering::Release);Ok(())
}
/// Early fixed descriptor reservation; no mapping or writes. Blocks future raw
/// Physical aliases before a userspace Start owner can exist.
pub(crate) fn kernel_mmio_owned(base:u64,bytes:u64)->bool{
    #[cfg(feature="enchilada-wcn-census")]
    if bytes!=0 && base<0x17242000 && base.saturating_add(bytes)>0x17240000{return true}
    #[cfg(feature="enchilada-indicator-check")]
    if bytes!=0 && base<0x9d400000+1080*2280*4 && base.saturating_add(bytes)>0x9d400000{return true}
    #[cfg(feature="enchilada-hold-reset")]
    if bytes!=0 && base<0x03941000 && base.saturating_add(bytes)>0x03940000{return true}
    if !ADMITTED.load(Ordering::Acquire)||bytes==0{return false}
    let end=base.checked_add(bytes).unwrap_or(u64::MAX);
    #[cfg(feature="enchilada-slim-power")]
    if base<0x171c2000 && 0x171c0000<end{return true}
    [(0x8c500000u64,0x1a00000u64),(0x86000000,0x200000),(0x17990000,4096),(0x1f43000,4096)].iter().any(|&(p,n)|base<p+n&&p<end)
}
pub(crate) fn input_handles(args:[u64;6])->Result<(u32,u32,u32),Error>{super::qcom_adsp_prepare::input_handles(args)}
#[derive(Clone,Copy,PartialEq,Eq,Debug)]enum Phase{Pinned,Mapped,Loaded,HostPublished,Authenticated,Ready,Published,Apr,Queried,Tone,Played,#[cfg(not(test))] Playback,#[cfg(not(test))] PlaybackRetained,Quarantined}
// The tone needs the real SMMU, amplifier and NC memory owners; the CPU
// models of this file (tools/check-adsp-start.py, cfg(test)) leave it out.
#[cfg(not(test))]
#[path="qcom_adsp_tone.rs"]
mod tone;
#[cfg(not(test))]
#[path="qcom_adsp_playback.rs"]
mod playback;
#[cfg(not(test))]
pub(crate) use playback::{MutedPlaybackBank, retained as playback_retained};

#[cfg(any(feature="enchilada-ngd-enumerate",feature="enchilada-wcn-census"))]
#[path="qcom_ngd_enum.rs"]
mod ngd_enum;
struct Inner{
    custody:ManuallyDrop<StartCustody>,firmware:Arc<Firmware>,_input:Arc<Memory>,
    image:Option<crate::paging::adsp::Image>,smem:Option<crate::paging::adsp::Smem>,
    irqs:Option<qcom_adsp_irqs::Owned>,edge:Option<qcom_mss_smem::adsp::Session>,
    receiver:Option<Receiver>,auth:Option<Authenticated>,phase:Phase,
    /// The open apr_audio_svc channel after GET_STATE, kept for the tone.
    apr:Option<(qcom_mss_smem::adsp::Glink,Probe)>,
    #[cfg(not(test))]
    playback:Option<playback::Playback>,
}
pub(crate) struct RunningSession{process:Arc<Process>,inner:UnsafeCell<Inner>,executing:AtomicBool,quarantined:AtomicBool,_charge:Charge}
// All mutable/non-Sync custody is serialized by one nonspinning CAS. At SMC
// no registry/handle/SCM spinlock, page-table lock or hardware Lock3 is held.
unsafe impl Send for RunningSession{}unsafe impl Sync for RunningSession{}
struct Transaction<'a>{session:&'a RunningSession}
impl core::ops::Deref for Transaction<'_>{type Target=Inner;fn deref(&self)->&Inner{unsafe{&*self.session.inner.get()}}}
impl core::ops::DerefMut for Transaction<'_>{fn deref_mut(&mut self)->&mut Inner{unsafe{&mut*self.session.inner.get()}}}
impl Drop for Transaction<'_>{fn drop(&mut self){self.session.executing.store(false,Ordering::Release)}}
impl RunningSession{
    fn transaction(&self)->Result<Transaction<'_>,Error>{self.executing.compare_exchange(false,true,Ordering::AcqRel,Ordering::Acquire).map_err(|_|Error::Busy)?;Ok(Transaction{session:self})}
    fn check(&self,inner:&Inner)->Result<(),Error>{if self.quarantined.load(Ordering::Acquire){return Err(Error::Busy)}inner.custody.verify()?;if let Some(irqs)=&inner.irqs{irqs.watchdog_quiet()?}Ok(())}
    fn quarantine(&self){self.quarantined.store(true,Ordering::Release);if let Ok(mut inner)=self.transaction(){inner.phase=Phase::Quarantined;inner.custody.quarantine()}}
    fn execute(&self)->Result<(),Error>{
        let mut inner=self.transaction()?;
        let result=(||{
            self.check(&inner)?;
            let started=crate::time::now_ns();
            // Copy admission tokens only; no hardware/power verifier runs under
            // the registry lock. Unique global ownership was reserved at boot.
            let (mapping,irq_admission)={let platform=PLATFORM.lock();let p=platform.as_ref().ok_or(Error::NotSupported)?;(p.mapping,p.irqs)};
            inner.image=Some(crate::paging::adsp::map_image(&mapping,&*inner.custody)?);
            inner.smem=Some(crate::paging::adsp::map_smem(&mapping,&*inner.custody)?);
            inner.irqs=Some(qcom_adsp_irqs::Owned::claim(&irq_admission,||inner.custody.verify())?);
            inner.phase=Phase::Mapped;
            crate::println!("qcom-adsp-start: image and SMEM mapped, 3 LPASS IRQs held masked in {} ms; lifecycle left {} ms",ms(crate::time::now_ns().saturating_sub(started)),ms(inner.custody.deadline()?.saturating_sub(crate::time::now_ns())));
            let load_start=crate::time::now_ns();
            let mut stager=Stager::new(inner.firmware.clone());
            let mut ops=LoadOps{custody:&inner.custody,image:inner.image.as_ref().ok_or(Error::Busy)?};
            while stager.step(&mut ops).map_err(load_error)?!=Progress::Complete{}
            inner.phase=Phase::Loaded;
            self.check(&inner)?;
            crate::println!("qcom-adsp-start: loaded 13 segments, {} bytes, read back equal in {} ms; lifecycle left {} ms",stager.written(),ms(crate::time::now_ns().saturating_sub(load_start)),ms(inner.custody.deadline()?.saturating_sub(crate::time::now_ns())));
            inner.edge=Some(qcom_mss_smem::adsp::Session::create(inner.smem.as_ref().ok_or(Error::Busy)?,&inner.custody)?);
            let baseline={let Inner{edge,custody,..}=&mut*inner;edge.as_mut().ok_or(Error::Busy)?.snapshot(custody)?};
            inner.receiver=Some(unsafe{Receiver::before_auth(1,baseline)}.map_err(|_|Error::InvalidArgs)?);
            inner.phase=Phase::HostPublished;
            self.check(&inner)?;
            crate::println!("qcom-adsp-start: SMP2P host429 published, peer443 before auth: {}; lifecycle left {} ms",Peer(baseline),ms(inner.custody.deadline()?.saturating_sub(crate::time::now_ns())));
            // SAFETY: exact immutable LOAD completed/readback, new host429 and
            // captured baseline, all three owned masked sources verified above;
            // all mapping/allocator/hardware/registry locks are released.
            let auth_start=crate::time::now_ns();
            inner.auth=Some(unsafe{inner.custody.auth()}?);
            inner.phase=Phase::Authenticated;
            unsafe{inner.receiver.as_mut().ok_or(Error::Busy)?.authenticated(1)}.map_err(|_|Error::AccessDenied)?;
            let ready_start=crate::time::now_ns();
            let deadline=inner.custody.deadline()?;
            crate::println!("qcom-adsp-start: AuthAndReset ok in {} ms; waiting for ready, lifecycle left {} ms",ms(ready_start.saturating_sub(auth_start)),ms(deadline.saturating_sub(ready_start)));
            // Linux waits 5 s for the ready bit, R11 10 s. End before the
            // lifecycle guard does, so this loop reports what it saw.
            let ready_end=ready_start.saturating_add(READY_BUDGET_NS).min(deadline.saturating_sub(END_MARGIN_NS));
            let mut watch=Watch{polls:0,transient:0,last:None,ready_at:None};
            loop{
                let now=crate::time::now_ns();
                if let Some(at)=watch.ready_at{
                    if now>=at.saturating_add(WATCH_NS)||now>=ready_end||watch.polls>=MAX_POLLS{break}
                }else if now>=ready_end||watch.polls>=MAX_POLLS{
                    let pending=inner.irqs.as_ref().ok_or(Error::Busy)?.pending_snapshot()?;
                    crate::println!("qcom-adsp-start: no ready bit after {} ms: {}; irq wdog/smp2p/glink={}/{}/{} retries={} polls={}",ms(now.saturating_sub(ready_start)),Peer(watch.last),pending[0] as u8,pending[1] as u8,pending[2] as u8,watch.transient,watch.polls);
                    return Err(Error::TimedOut)
                }
                watch.polls+=1;
                if inner.irqs.as_ref().ok_or(Error::Busy)?.pending_snapshot()?[0]{
                    crate::println!("qcom-adsp-start: ADSP watchdog IRQ pending after {} ms: {}",ms(now.saturating_sub(ready_start)),Peer(watch.last));
                    return Err(Error::Busy)
                }
                self.check(&inner)?;
                let Inner{edge,custody,receiver,..}=&mut*inner;
                let edge=edge.as_mut().ok_or(Error::Busy)?;
                // Busy here is SMEM lock contention with the booting DSP, or its
                // header changing during the copy: poll again.
                let snapshot=match edge.snapshot(custody){Ok(s)=>s,Err(Error::Busy)=>{watch.transient+=1;pace(now);continue}Err(e)=>return Err(e)};
                if let Some(peer)=&snapshot{watch.last=Some(*peer);edge.negotiate(custody,peer)?;}
                let receiver=receiver.as_mut().ok_or(Error::Busy)?;
                let effects=match receiver.observe(1,snapshot,edge.flags()){
                    Ok(effects)=>effects,
                    Err(_)=>{crate::println!("qcom-adsp-start: ADSP fatal or item lost after {} ms: {}",ms(now.saturating_sub(ready_start)),Peer(watch.last));return Err(Error::AccessDenied)}
                };
                if effects.restart{crate::println!("qcom-adsp-start: ADSP restarted after {} ms: {}",ms(now.saturating_sub(ready_start)),Peer(watch.last));return Err(Error::Busy)}
                if let Some(flags)=effects.ack_flags{edge.acknowledge(custody,flags)?;}
                if watch.ready_at.is_none()&&receiver.qualified_ready(){
                    self.check(&inner)?;
                    let Inner{custody,auth,..}=&mut*inner;
                    unsafe{custody.mark_running(auth.as_ref().ok_or(Error::AccessDenied)?)}?;
                    inner.phase=Phase::Ready;
                    watch.ready_at=Some(now);
                    crate::println!("qcom-adsp-start: ready bit after {} ms: {}",ms(now.saturating_sub(ready_start)),Peer(watch.last));
                }
                pace(now);
            }
            self.check(&inner)?;
            if !inner.receiver.as_ref().is_some_and(|r|r.qualified_ready()){return Err(Error::Busy)}
            let at=watch.ready_at.ok_or(Error::Busy)?;
            crate::println!("qcom-adsp-start: PASS ADSP running: ready after {} ms, then {} ms without fatal or watchdog; {}",ms(at.saturating_sub(ready_start)),ms(crate::time::now_ns().saturating_sub(at)),Peer(watch.last));
            Ok(())
        })();
        if let Err(error)=result{
            crate::println!("qcom-adsp-start: FAIL {error:?} in phase {:?}; ADSP left as is until reset",inner.phase);
            inner.custody.quarantine();inner.phase=Phase::Quarantined;self.quarantined.store(true,Ordering::Release);
        }
        result
    }
}
/// APR stage: R11 APR_OPEN_TIMEOUT_MS (5 s) bounds the channel open and
/// q6core 100 ms the reply, plus 0.4 s to see a late reply. It ends 3 s before
/// the lifecycle guard so that the reboot still comes first.
const APR_BUDGET_NS:u64=6_000_000_000;
const APR_END_MARGIN_NS:u64=3_000_000_000;
const APR_MIN_NS:u64=1_000_000_000;
const APR_POLL_NS:u64=200_000;
const APR_MAX_POLLS:u32=40_000;
/// SMEM-lock lookups of the ADSP FIFO and peer443 checks, at most this often.
const APR_LOOKUP_NS:u64=5_000_000;
const APR_HEALTH_NS:u64=10_000_000;
struct Hex<'a>(&'a [u8]);
impl core::fmt::Display for Hex<'_>{
    fn fmt(&self,f:&mut core::fmt::Formatter<'_>)->core::fmt::Result{
        for (n,b) in self.0.iter().enumerate(){if n>0&&n%4==0{f.write_str(" ")?}write!(f,"{b:02x}")?}
        Ok(())
    }
}
/// Names of the other channels the ADSP opened.
struct Channels<'a>(&'a apr::Observed);
impl core::fmt::Display for Channels<'_>{
    fn fmt(&self,f:&mut core::fmt::Formatter<'_>)->core::fmt::Result{
        let o=self.0;
        if o.channel_count==0{return f.write_str("none")}
        for (n,name) in o.channels.iter().take(o.channel_count.min(apr::CHANNELS)).enumerate(){
            if n>0{f.write_str(",")?}
            for &b in name.iter().take_while(|&&b|b!=0){write!(f,"{}",if b.is_ascii_graphic(){b as char}else{'?'})?}
        }
        if o.channel_count>apr::CHANNELS{write!(f,",+{}",o.channel_count-apr::CHANNELS)?}
        Ok(())
    }
}
fn audio_error(e:qcom_audio::Error)->Error{
    use qcom_audio::Error as E;
    match e{E::Timeout=>Error::TimedOut,E::Busy=>Error::Busy,E::Dsp(_)=>Error::NotSupported,E::Poisoned=>Error::PeerClosed,E::Invalid|E::Malformed=>Error::InvalidArgs,_=>Error::AccessDenied}
}
/// Diagnostic lines before the final FAIL line.
fn report(probe:&Probe,irqs:&qcom_adsp_irqs::Owned){
    let o=probe.observed();
    #[cfg(feature="enchilada-slim-census")]
    crate::println!("qcom-slim-census: IPCRTR channel / packet count / SLIM service {:?}",probe.nameservice());
    let glink=irqs.pending_snapshot().map(|p|p[2] as u8).unwrap_or(9);
    crate::println!("qcom-adsp-apr: rx480={:x?} frames rx/tx={}/{} cmds={:#06x} last={:x?} version={:x?} apr remote-open/ack={}/{} intents={} ignored={} foreign={} irq={} channels {}",
        probe.edge().rx(),o.rx_frames,o.tx_frames,o.commands,o.last_header,o.remote_version,o.apr_remote_open as u8,probe.open_acked() as u8,probe.free_remote_intents(),probe.ignored_intents(),probe.foreign_commands(),glink,Channels(o));
    if let Some(d)=o.data{crate::println!("qcom-adsp-apr: last data {} bytes: {}",d.len,Hex(d.bytes()))}
    if let Some(r)=o.reply{crate::println!("qcom-adsp-apr: reply {} ms after start, {} bytes: {}",r.at_us/1000,r.len,Hex(r.bytes()))}
}
use qcom_audio::adsp_apr::{self as apr,Probe,Stage};
struct Failure{cause:&'static str,detail:Option<qcom_audio::Error>,stage:Option<Stage>}
impl RunningSession{
    /// One read-only AVCS GET_STATE after a published start: attach the LPASS
    /// GLINK edge, negotiate, open apr_audio_svc and return the raw state.
    /// Every failure quarantines the session; the ADSP stays as it is.
    pub(crate) fn core_state(&self,process:&Arc<Process>,#[cfg(feature="enchilada-wake-peer")] peer:Arc<crate::ipc::ChannelEnd>)->Result<u32,Error>{
        if !Arc::ptr_eq(process,&self.process){return Err(Error::AccessDenied)}
        #[cfg(feature="enchilada-wcn-census")]let bt=super::qcom_power::wcn_owner(process)?;
        let mut inner=self.transaction()?;
        if inner.phase!=Phase::Published{return Err(Error::Busy)}
        #[cfg(feature="enchilada-wake-peer")]
        let mut peer=wake_peer::Peer::new(peer)?; // loaded decoder must acknowledge before any source is released
        inner.phase=Phase::Apr;
        let started=crate::time::now_ns();
        let mut failure=Failure{cause:"setup",detail:None,stage:None};
        let result=(||{
            self.check(&inner)?;
            let deadline=inner.custody.deadline()?;
            let end=started.saturating_add(APR_BUDGET_NS).min(deadline.saturating_sub(APR_END_MARGIN_NS));
            if end<started.saturating_add(APR_MIN_NS){
                failure.cause="lifecycle too short";
                return Err(Error::TimedOut)
            }
            let Inner{edge,custody,irqs,receiver,..}=&mut*inner;
            let edge=edge.as_mut().ok_or(Error::Busy)?;
            let irqs=irqs.as_ref().ok_or(Error::Busy)?;
            let receiver=receiver.as_mut().ok_or(Error::Busy)?;
            failure.cause="GLINK items";
            let mut window=edge.glink_attach(custody)?;
            let mut channel=qcom_audio::adsp_glink::Edge::new(window.descriptor.offset,window.tx.offset).map_err(audio_error)?;
            channel.activate(&mut window).map_err(|e|{failure.detail=Some(e);audio_error(e)})?;
            crate::println!("qcom-adsp-apr: GLINK items 478/479 {} at {:#x}/{:#x}; lifecycle left {} ms",if window.existing{"found"}else{"allocated"},window.descriptor.offset,window.tx.offset,ms(deadline.saturating_sub(crate::time::now_ns())));
            let mut probe=Probe::new(channel,crate::time::now_ns()/1000,end/1000).map_err(audio_error)?;
            #[cfg(feature="enchilada-slim-census")]
            probe.discover_slimbus().map_err(audio_error)?;
            let (mut polls,mut next_lookup,mut next_health,mut stage)=(0u32,0u64,0u64,Stage::RxFifo);
            loop{
                let now=crate::time::now_ns();
                failure.stage=Some(probe.stage());
                if now>=end||polls>=APR_MAX_POLLS{failure.cause="timed out";report(&probe,irqs);return Err(Error::TimedOut)}
                polls+=1;
                if irqs.pending_snapshot()?[0]{failure.cause="ADSP watchdog IRQ";report(&probe,irqs);return Err(Error::Busy)}
                if now>=next_health{
                    next_health=now.saturating_add(APR_HEALTH_NS);
                    if self.quarantined.load(Ordering::Acquire){return Err(Error::Busy)}
                    failure.cause="custody";
                    custody.verify()?;
                    match edge.snapshot(custody){
                        Ok(snapshot)=>match receiver.observe(1,snapshot,edge.flags()){
                            Ok(effects)=>{
                                if effects.restart{failure.cause="ADSP restarted";report(&probe,irqs);return Err(Error::Busy)}
                                if let Some(flags)=effects.ack_flags{edge.acknowledge(custody,flags)?;}
                            }
                            Err(_)=>{failure.cause="ADSP fatal or item lost";report(&probe,irqs);return Err(Error::AccessDenied)}
                        },
                        Err(Error::Busy)=>{}
                        Err(e)=>return Err(e),
                    }
                }
                if probe.needs_rx()&&now>=next_lookup{
                    next_lookup=now.saturating_add(APR_LOOKUP_NS);
                    failure.cause="FIFO 480 lookup";
                    match edge.glink_rx(custody,&mut window){
                        Ok(Some(item))=>{
                            if let Err(e)=probe.attach_rx(item.offset,item.size){
                                failure.cause="ADSP FIFO 480";failure.detail=Some(e);report(&probe,irqs);
                                crate::println!("qcom-adsp-apr: ADSP FIFO 480 at {:#x}, {} bytes, cached list {}",item.offset,item.size,item.cached as u8);
                                return Err(audio_error(e))
                            }
                            crate::println!("qcom-adsp-apr: ADSP FIFO 480 at {:#x}, {} bytes, cached list {}, after {} ms",item.offset,item.size,item.cached as u8,ms(now.saturating_sub(started)));
                        }
                        Ok(None)|Err(Error::Busy)=>{}
                        Err(e)=>return Err(e),
                    }
                }
                #[cfg(feature="enchilada-slim-census")]
                if let Some(state)=probe.observed().state {
                    if let Some((node,port))=probe.nameservice().2 {
                        #[cfg(feature="enchilada-wcn-census")]{
                            use qcom_audio::lpass_ns::Vote;
                            let verify=||{custody.verify_mapping_window()?;irqs.watchdog_quiet()?;super::qcom_power::bt_operation(process,&bt,|_|Ok(()))};
                            verify()?;
                            match probe.wcn_vote(now/1000).map_err(audio_error)?{
                                Vote::Idle|Vote::Selected=>probe.advance_wcn_vote(now/1000).map_err(audio_error)?,
                                Vote::Active=>{
                                    // Exactly the fixed, tree-admitted V2 controller and odd bank.
                                    // results/wake-word-2235/wcn-address-132: two distinct devices on
                                    // this bank with HCI ready. No audio channel, SCO, pairing or AFE.
                                    let control=crate::mem::map_mmio(0x17240000,4096);
                                    let bank=crate::mem::map_mmio(0x17241000,4096);
                                    verify()?;let version=dross_abi::io::read32(control)>>16;
                                    if version!=0x201{return Err(Error::NotSupported)}
                                    verify()?;let cfg=dross_abi::io::read32(bank);verify()?;let status=dross_abi::io::read32(bank+4);
                                    crate::println!("qcom-wcn: instance 1 active version={version:#x} cfg={cfg:#x} status={status:#x}; no audio");
                                    ngd_enum::wcn(end,&verify)?;
                                    probe.advance_wcn_vote(crate::time::now_ns()/1000).map_err(audio_error)?;
                                }
                                Vote::Released=>{crate::println!("qcom-wcn: PASS private instance 1 SELECT/ACTIVE/INACTIVE; built-in untouched");return Ok((state,window,probe))}
                                _=>{}
                            }
                        }
                        #[cfg(not(any(feature="enchilada-slim-power",feature="enchilada-wcn-census")))] {
                            crate::println!("qcom-slim-census: PASS service=0x301 version=1 instance=0 node={node} port={port} APR state={state:#x}; no QMI power");return Ok((state,window,probe))
                        }
                        #[cfg(feature="enchilada-slim-power")] {
                            use qcom_audio::lpass_ns::Vote;
                            match probe.slim_vote(now/1000).map_err(audio_error)? {
                                Vote::Idle|Vote::Selected=>probe.advance_slim_vote(now/1000).map_err(audio_error)?,
                                Vote::Active=>{
                                    // No bus traffic, config writes or codec/IFD accesses. Only on our
                                    // exact controller, after its session's ACTIVE ack and fresh custody.
                                    custody.verify()?;irqs.watchdog_quiet()?;
                                    #[cfg(all(feature="enchilada-page-check",not(feature="enchilada-bottom-meter")))]
                                    capture_page::qualify(&mut probe,&mut window,end,||{custody.verify_mapping_window()?;irqs.watchdog_quiet()})?;
                                    let base=crate::mem::map_mmio(0x171c0000,4096);
                                    let bank=crate::mem::map_mmio(0x171c1000,4096);
                                    let version=dross_abi::io::read32(base)>>16;
                                    let cfg=dross_abi::io::read32(bank);let status=dross_abi::io::read32(bank+4);
                                    crate::println!("qcom-slim-power: active node={node} port={port} version={version:#x} cfg={cfg:#x} status={status:#x}");
                                    #[cfg(feature="enchilada-ngd-enumerate")]
                                    {if version!=0x201{return Err(Error::NotSupported)}let guard=||{custody.verify_mapping_window()?;irqs.watchdog_quiet()};ngd_enum::census(bank,end,&guard,#[cfg(feature="enchilada-bottom-meter")] |lease|capture_page::level(&mut probe,&mut window,end,lease,&guard,#[cfg(feature="enchilada-wake-peer")] &mut peer))?;}
                                    #[cfg(all(feature="enchilada-afe-configcheck",not(feature="enchilada-bottom-meter")))]
                                    {let guard=||{custody.verify_mapping_window()?;irqs.watchdog_quiet()};
                                     let token=0x21001;let pkt=qcom_audio::capture_stream::bottom_afe_config(token).map_err(audio_error)?;
                                     let status=capture_basic(&mut probe,&mut window,&pkt,end,&guard)?;
                                     crate::println!("qcom-wcd: AFE SLIMBUS_0_TX config status={status}, mono 48k/16 ch128, not started");if status!=0{return Err(Error::NotSupported)}}
                                    probe.advance_slim_vote(crate::time::now_ns()/1000).map_err(audio_error)?;
                                }
                                Vote::Released=>{#[cfg(feature="enchilada-wake-peer")]peer.verified_off()?;crate::println!("qcom-slim-power: PASS SELECT/ACTIVE/INACTIVE acknowledged");return Ok((state,window,probe))}
                                _=>{}
                            }
                        }
                    }
                    if probe.poll(&mut window,crate::time::now_ns()/1000).map_err(audio_error)?.is_some(){return Err(Error::AccessDenied)}
                    pace_for(now,APR_POLL_NS);continue
                }
                let step=probe.step(&mut window,now/1000);
                let after=ms(crate::time::now_ns().saturating_sub(started));
                let next=probe.stage();failure.stage=Some(next);
                if next!=stage{
                    if stage<=Stage::Version&&next>Stage::Version{crate::println!("qcom-adsp-apr: GLINK version agreed, features {:#x}, after {} ms",probe.features().unwrap_or(0),after)}
                    if stage<=Stage::Channel&&next>Stage::Channel{crate::println!("qcom-adsp-apr: apr_audio_svc open after {} ms; ADSP channels {}",after,Channels(probe.observed()))}
                    if stage<=Stage::Intent&&next>Stage::Intent&&next!=Stage::Done{crate::println!("qcom-adsp-apr: GET_STATE sent after {} ms, remote intents {}",after,probe.free_remote_intents())}
                    stage=next;
                }
                match step{
                    Ok(Some(state))=>{
                        if let Some(r)=probe.observed().reply{crate::println!("qcom-adsp-apr: reply {} bytes: {}",r.len,Hex(r.bytes()))}
                        crate::println!("qcom-adsp-apr: PASS AVCS state={state:#x} after {after} ms; ignored intents {}, foreign commands {}",probe.ignored_intents(),probe.foreign_commands());
                        #[cfg(not(feature="enchilada-slim-census"))]
                        return Ok((state,window,probe));
                    }
                    Ok(None)=>{}
                    Err(e)=>{failure.cause="GLINK/APR";failure.detail=Some(e);report(&probe,irqs);return Err(audio_error(e))}
                }
                pace_for(now,APR_POLL_NS);
            }
        })();
        match result{
            Ok((state,window,probe))=>{inner.apr=Some((window,probe));inner.phase=Phase::Queried;Ok(state)}
            Err(error)=>{
                let after=ms(crate::time::now_ns().saturating_sub(started));
                match (failure.detail,failure.stage){
                    (Some(d),Some(s))=>crate::println!("qcom-adsp-apr: FAIL {error:?} {d:?}, {} at {s:?} after {after} ms",failure.cause),
                    (None,Some(s))=>crate::println!("qcom-adsp-apr: FAIL {error:?}, {} at {s:?} after {after} ms",failure.cause),
                    (Some(d),None)=>crate::println!("qcom-adsp-apr: FAIL {error:?} {d:?}, {} after {after} ms",failure.cause),
                    (None,None)=>crate::println!("qcom-adsp-apr: FAIL {error:?}, {} after {after} ms",failure.cause),
                }
                inner.custody.quarantine();inner.phase=Phase::Quarantined;self.quarantined.store(true,Ordering::Release);
                Err(error)
            }
        }
    }
}
unsafe impl crate::paging::adsp::Owner for StartCustody{
    fn verify(&self)->Result<(),Error>{StartCustody::verify(self)}
    fn verify_mapping_window(&self)->Result<(),Error>{StartCustody::verify_mapping_window(self)}
}
struct LoadOps<'a>{custody:&'a StartCustody,image:&'a crate::paging::adsp::Image}
fn load_error(error:adsp_load::Error)->Error{match error{adsp_load::Error::Deadline=>Error::TimedOut,adsp_load::Error::Allocation=>Error::NoMemory,_=>Error::AccessDenied}}
unsafe impl adsp_load::Operations for LoadOps<'_>{
    fn verify_owner_and_original_deadline(&mut self)->adsp_load::Result<()>{self.custody.verify().map_err(|e|if e==Error::TimedOut{adsp_load::Error::Deadline}else{adsp_load::Error::Owner})}
    fn write(&mut self,d:u64,b:&[u8])->adsp_load::Result<()>{self.image.write(self.custody,d,b).map_err(|_|adsp_load::Error::Write)}
    fn barrier(&mut self)->adsp_load::Result<()>{
        #[cfg(target_arch="aarch64")]
        unsafe{core::arch::asm!("dsb sy",options(nostack,preserves_flags))};
        #[cfg(not(target_arch="aarch64"))]
        core::sync::atomic::fence(Ordering::SeqCst);
        Ok(())}
    fn readback_matches(&mut self,d:u64,b:&[u8])->adsp_load::Result<bool>{self.image.readback(self.custody,d,b).map_err(|_|adsp_load::Error::Readback)}
}
pub(crate) struct PendingRunning{session:Arc<RunningSession>,complete:bool}
impl PendingRunning{
    pub(crate) fn session(&self)->Arc<RunningSession>{self.session.clone()}
    pub(crate) fn complete_after_install(&mut self)->Result<(),Error>{
        let result=self.recheck();
        if let Err(error)=result{crate::println!("qcom-adsp-start: FAIL {error:?} rechecking ready before returning the handle");}
        result
    }
    fn recheck(&mut self)->Result<(),Error>{
        let mut inner=self.session.transaction()?;
        if inner.phase!=Phase::Ready||inner.auth.is_none()||!inner.receiver.as_ref().is_some_and(|r|r.qualified_ready()){return Err(Error::Busy)}
        self.session.check(&inner)?;
        let Inner{edge,custody,receiver,..}=&mut*inner;
        let edge=edge.as_mut().ok_or(Error::Busy)?;
        // SMEM lock contention with the running DSP is transient; each
        // attempt already waits up to 10 ms for the hardware lock.
        let mut snapshot=Err(Error::Busy);
        for _ in 0..3{snapshot=edge.snapshot(custody);if snapshot!=Err(Error::Busy){break}}
        let snapshot=snapshot?;
        let receiver=receiver.as_mut().ok_or(Error::Busy)?;
        let effects=receiver.observe(1,snapshot,edge.flags()).map_err(|_|Error::AccessDenied)?;
        if effects.restart||effects.ack_flags.is_some()||!receiver.qualified_ready(){return Err(Error::Busy)}
        self.session.check(&inner)?;inner.phase=Phase::Published;self.complete=true;Ok(())
    }
}
impl Drop for PendingRunning{fn drop(&mut self){if !self.complete{self.session.quarantine()}}}
pub(crate) fn start(process:&Arc<Process>,authority:&Resource,initialized:Arc<InitializedSession>,bundle:Arc<Memory>)->Result<PendingRunning,Error>{
    if authority.kind!=Kind::AdspStart{return Err(Error::WrongType)}
    if authority.base!=1||authority.size!=1{return Err(Error::AccessDenied)}
    if !ADMITTED.load(Ordering::Acquire){return Err(Error::NotSupported)}
    initialized.verify_owner(process)?;
    let preflight=crate::time::now_ns();
    use qcom_audio::adsp_load::bundle::{Bundle,PADDED_BYTES};
    if !bundle.is_immutable()||bundle.writable()||bundle.size()!=PADDED_BYTES as u64{return Err(Error::AccessDenied)}
    for n in 0..PADDED_BYTES/4096{
        let p=bundle.page_phys(n);let end=p.checked_add(4096).ok_or(Error::OutOfRange)?;
        if p==0||[(0x8c500000u64,0x1a00000u64),(0x86000000,0x200000),(0x8df00000,0x100000),(0x8e000000,0x7800000),(0x96500000,0x300000),(0x8c415000,0x2000)].iter().any(|&(at,n)|p<at+n&&at<end){return Err(Error::AccessDenied)}
    }
    let charge=process.account.reserve((PADDED_BYTES*2+16384)as u64)?;
    let mut bytes=Vec::new();bytes.try_reserve_exact(PADDED_BYTES).map_err(|_|Error::NoMemory)?;bytes.resize(PADDED_BYTES,0);bundle.read(0,&mut bytes)?;
    let parsed=Bundle::parse(&bytes).map_err(load_error)?;
    let mut metadata=[0u8;7452];initialized.verify_owner(process)?;
    let custody=initialized.claim_start(process)?;
    custody.image().read(0,&mut metadata)?;
    let firmware=Arc::new(Firmware::parse(&metadata,|index|parsed.segment(index)).map_err(|_|Error::InvalidArgs)?);
    // One handset's image throughout: the 6T's parts never stage under the 6's metadata, nor the reverse.
    if firmware.variant()!=parsed.variant(){return Err(Error::InvalidArgs)}
    custody.verify()?;
    crate::println!("qcom-adsp-start: bundle checked in {} ms; lifecycle left {} ms",ms(crate::time::now_ns().saturating_sub(preflight)),ms(custody.deadline()?.saturating_sub(crate::time::now_ns())));
    let session=Arc::new(RunningSession{process:process.clone(),inner:UnsafeCell::new(Inner{custody:ManuallyDrop::new(custody),firmware,_input:bundle,image:None,smem:None,irqs:None,edge:None,receiver:None,auth:None,phase:Phase::Pinned,apr:None,#[cfg(not(test))] playback:None}),executing:AtomicBool::new(false),quarantined:AtomicBool::new(false),_charge:charge});
    *RETAINED.lock()=Some(session.clone());
    session.execute()?;Ok(PendingRunning{session,complete:false})
}
#[cfg(test)]
#[path="qcom_adsp_start_tests.rs"]
mod tests;

#[cfg(feature="enchilada-afe-configcheck")]
fn capture_basic(probe:&mut qcom_audio::adsp_apr::Probe,window:&mut impl qcom_audio::adsp_glink::Shared,packet:&[u8],end:u64,guard:&impl Fn()->Result<(),Error>)->Result<u32,Error>{
 use qcom_audio::apr::{Header,BASIC_RESULT};let want=Header::parse(packet).map_err(audio_error)?;let now=crate::time::now_ns();let until=end.min(now.saturating_add(100_000_000));guard()?;if now>=until{return Err(Error::TimedOut)}
 probe.send(window,packet,now/1000).map_err(audio_error)?;
 for _ in 0..100_000 {let now=crate::time::now_ns();if now>=until{return Err(Error::TimedOut)}guard()?;if let Some(p)=probe.poll(window,now/1000).map_err(audio_error)?{let h=Header::parse(&p).map_err(audio_error)?;let b=h.payload(&p);
 if h.token!=want.token||h.message_type!=1||h.source_domain!=want.destination_domain||h.destination_domain!=want.source_domain||h.source_service!=want.destination_service||h.destination_service!=want.source_service||h.source_port!=want.destination_port||h.destination_port!=want.source_port||b.get(..4)!=Some(want.opcode.to_le_bytes().as_slice()){return Err(Error::InvalidArgs)}
 match(h.opcode,b.len()){(0x100be,4)=>continue,(BASIC_RESULT,8)=>return Ok(u32::from_le_bytes(b[4..8].try_into().unwrap())),_=>return Err(Error::InvalidArgs)}
 }core::hint::spin_loop()}Err(Error::TimedOut)
}

#[cfg(feature="enchilada-page-check")]
#[path="qcom_capture_page.rs"]mod capture_page;

#[cfg(feature="enchilada-wake-peer")]
#[path="qcom_wake_peer.rs"]mod wake_peer;
