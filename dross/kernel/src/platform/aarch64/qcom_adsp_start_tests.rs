//! Actual Start transaction on CPU fixture boundaries; no native provider.
use super::*;
#[test]fn actual_start_sequence_and_quarantine(){
    let case=std::env::var("START_CASE").unwrap();
    let tree=std::fs::read(std::env::var("START_DTB").unwrap()).unwrap();
    register(&fdt::Fdt::new(&tree).unwrap()).unwrap();
    let process=crate::process::Process::fixture();
    let init=InitializedSession::fixture(&process);
    let bundle=Arc::new(Memory::fixture());
    let grant=Resource{kind:Kind::AdspStart,base:1,size:1};
    for invalid in [[1,1,3,0,0,0],[1,2,3,1,0,0],[1,2,3,0,0,1]]{assert_eq!(input_handles(invalid),Err(Error::InvalidArgs));}
    let result=start(&process,&grant,init,bundle);
    let ready=["healthy","publish-expired","publish-drop","busy-then-ready","unpublished-then-ready","features0"];
    if ready.contains(&case.as_str()) {
        let mut pending=result.unwrap();
        let session=pending.session();
        assert_eq!(session.transaction().unwrap().phase,Phase::Ready);
        assert_eq!(*crate::fixture::EVENTS.lock().last().unwrap(),if case=="features0"{"negotiated"}else{"mark-running"});
        assert!(crate::fixture::EVENTS.lock().contains(&"mark-running"));
        assert_eq!(crate::fixture::EVENTS.lock().contains(&"negotiated"),case=="features0");
        assert_eq!(crate::fixture::AUTH.load(Ordering::Acquire),1);
        if case=="publish-expired"{crate::fixture::LIVE.store(false,Ordering::Release);assert!(pending.complete_after_install().is_err());drop(pending);assert!(session.quarantined.load(Ordering::Acquire));}
        else if case=="publish-drop"{drop(pending);assert!(session.quarantined.load(Ordering::Acquire));}
        else{pending.complete_after_install().unwrap();assert!(pending.complete_after_install().is_err());assert_eq!(session.transaction().unwrap().phase,Phase::Published);drop(pending);assert!(!session.quarantined.load(Ordering::Acquire));}
    }else{
        let error=result.err().unwrap_or_else(||panic!("negative case {case}"));
        match case.as_str(){
            "never-ready"=>assert_eq!(error,Error::TimedOut),
            "wdog"|"restart"=>assert_eq!(error,Error::Busy),
            "fatal"|"fatal-after-ready"=>assert_eq!(error,Error::AccessDenied),
            _=>{}
        }
        if let Some(session)=RETAINED.lock().as_ref(){assert!(session.quarantined.load(Ordering::Acquire));assert_eq!(session.transaction().unwrap().phase,Phase::Quarantined);}
        if matches!(case.as_str(),"map-fail"|"irq-pending"|"load-write"|"load-readback"|"host-fail"){assert_eq!(crate::fixture::AUTH.load(Ordering::Acquire),0);}
        if matches!(case.as_str(),"never-ready"|"wdog"|"fatal-after-ready"){assert_eq!(crate::fixture::AUTH.load(Ordering::Acquire),1);}
        // Fatal after the ready bit was seen still fails the start.
        assert_eq!(crate::fixture::EVENTS.lock().contains(&"mark-running"),case=="fatal-after-ready");
    }
    assert_eq!(crate::fixture::BORROWS.load(Ordering::Acquire),1,"Start cannot borrow/renew lifecycle");
    assert_eq!(crate::fixture::DROPS.load(Ordering::Acquire),0,"all actual custody retained to reset");
}
