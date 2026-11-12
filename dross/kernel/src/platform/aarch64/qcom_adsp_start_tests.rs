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
    let ready=["apr-healthy","apr-phone","apr-wrong-process","apr-no-fifo","apr-silent","apr-unsupported","apr-items-fail","apr-fatal","apr-wdog","healthy","publish-expired","publish-drop","busy-then-ready","unpublished-then-ready","features0"];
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
        if case.starts_with("apr-"){apr_stage(&case,&session,&process);}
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
/// The APR stage after a published start, against the simulated ADSP peer.
fn apr_stage(case:&str,session:&Arc<RunningSession>,process:&Arc<crate::process::Process>){
    assert!(!crate::fixture::EVENTS.lock().contains(&"glink-attach"),"start never touches GLINK");
    if case=="apr-wrong-process"{
        assert_eq!(session.core_state(&crate::process::Process::fixture()),Err(Error::AccessDenied));
        assert!(!session.quarantined.load(Ordering::Acquire));
        assert_eq!(session.transaction().unwrap().phase,Phase::Published);
    }
    let result=session.core_state(process);
    let expected=match case{
        // apr-phone: the adsp-apr-1 sequence (more than 64 intents, five other channels).
        "apr-healthy"|"apr-wrong-process"|"apr-phone"=>Ok(1),
        "apr-no-fifo"|"apr-silent"=>Err(Error::TimedOut),
        "apr-unsupported"=>Err(Error::NotSupported),
        "apr-items-fail"|"apr-wdog"=>Err(Error::Busy),
        "apr-fatal"=>Err(Error::AccessDenied),
        _=>unreachable!(),
    };
    assert_eq!(result,expected,"{case}");
    assert!(crate::fixture::EVENTS.lock().contains(&"glink-attach"));
    if result.is_ok(){
        assert_eq!(session.transaction().unwrap().phase,Phase::Queried);
        assert!(!session.quarantined.load(Ordering::Acquire));
        assert_eq!(session.core_state(process),Err(Error::Busy),"one query per Running");
    }else{
        assert!(session.quarantined.load(Ordering::Acquire));
        assert_eq!(session.transaction().unwrap().phase,Phase::Quarantined);
        assert!(session.core_state(process).is_err());
    }
}
