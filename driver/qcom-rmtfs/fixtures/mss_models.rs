// CPU boundaries only. The real factory/transaction/receipt bodies are included;
// modeled power/SMP2P/clock/SCM are not native ownership or an asset verifier.
pub mod qcom_mss_session {
    use super::super::*;
    use alloc::boxed::Box;
    struct Owned { process:Arc<crate::process::Process>,epoch:u64,power:Arc<super::qcom_power::Lease> }
    struct Backend { owned:Owned }
    struct Startup(Backend);
    impl Startup { fn running_backend(&mut self)->Result<&mut Backend,Error>{Ok(&mut self.0)} }
    pub(super) struct Session { startup:Startup,epoch:u64 }
    static RETAINED:spin::Mutex<Option<Box<Session>>>=spin::Mutex::new(None);
    #[cfg(test)]pub fn fixture_mss(p:&Arc<crate::process::Process>){*RETAINED.lock()=Some(Box::new(Session{epoch:1,startup:Startup(Backend{owned:Owned{process:p.clone(),epoch:1,power:super::qcom_power::Lease::fixture(p,3,true)}})}));}
    pub mod wlfw {
        use super::{Owned,RETAINED};use super::super::super::*;use crate::process::Process;
        pub mod asset{pub struct Asset;}
        fn mss_error(e:Error)->Error{e}
        #[cfg(not(test))]fn live(_: &mut Owned,_:&Arc<Process>)->Result<(),Error>{Err(Error::NotSupported)}
        #[cfg(test)]fn live(owned:&mut Owned,p:&Arc<Process>)->Result<(),Error>{if !Arc::ptr_eq(&owned.process,p){Err(Error::AccessDenied)}else{Ok(())}}
        #[path="@RFSA_PATH@"]pub(crate) mod rfsa;
        #[cfg(test)]pub fn fixture_buffer(p:&Arc<Process>,guard:&super::super::qcom_watchdog_runtime::FiniteGuard)->Arc<rfsa::Buffer>{let data=std::fs::read(std::env::var("RMTFS_DTB").unwrap()).unwrap();let m=rfsa::Metadata::admit(&fdt::Fdt::new(&data).unwrap()).unwrap();rfsa::acquire(&m,p,Arc::new(asset::Asset),guard).unwrap()}
        #[cfg(test)]pub fn fixture_finish(claim:&Arc<super::super::qcom_rmtfs::attachment::Claim>,buffer:&Arc<rfsa::Buffer>,p:&Arc<Process>,guard:&mut super::super::qcom_watchdog_runtime::FiniteGuard)->Result<(),Error>{
            let mut slot=RETAINED.lock();let owned=&mut slot.as_mut().unwrap().startup.0.owned;
            let receipt=buffer.receipt_owned(owned,p,guard,guard.deadline())?;claim.complete(receipt)?;
            if let Err(e)=guard.complete_after_healthy_operation(){claim.poison();return Err(e)}Ok(())
        }
    }
}
pub mod qcom_scm {
    #[path="@SCM_LOCK_PATH@"]mod real;
    pub(crate) use real::Serialization;
}
pub mod qcom_wlfw {
    use super::super::*;use qcom_platform::publication::{Attempt,Owner as PublicationOwner,Publication};
    pub struct Session{publication:Publication,runtime:spin::Mutex<Runtime>}
    struct Runtime{claim:Arc<super::qcom_rmtfs::attachment::Claim>}
    struct Published(Arc<Session>);
    impl PublicationOwner for Published{fn publication(&self)->&Publication{&self.0.publication}}
    pub struct Acquisition{attempt:Attempt<Published>}
    @ACQUISITION_DROP@
    impl Acquisition{
        #[cfg(test)]pub fn fixture(claim:Arc<super::qcom_rmtfs::attachment::Claim>)->Self{Self{attempt:Attempt::new(Published(Arc::new(Session{publication:Publication::new(),runtime:spin::Mutex::new(Runtime{claim})})),true)}}
        #[cfg(test)]pub fn session(&self)->Arc<Session>{self.attempt.owner().0.clone()}
        #[cfg(test)]pub fn finish(mut self,buffer:&Arc<super::qcom_mss_session::wlfw::rfsa::Buffer>,p:&Arc<crate::process::Process>,guard:&mut super::qcom_watchdog_runtime::FiniteGuard)->Result<(),Error>{let claim=self.attempt.owner().0.runtime.lock().claim.clone();super::qcom_mss_session::wlfw::fixture_finish(&claim,buffer,p,guard)?;unsafe{self.attempt.finish_after_guard_and_install()}.map_err(|_|Error::Busy)}
    }
    impl Session{#[cfg(test)]pub fn fixture_quarantined(&self)->bool{self.publication.quarantined()}}
}
