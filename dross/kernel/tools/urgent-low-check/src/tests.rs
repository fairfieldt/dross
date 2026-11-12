use crate::*;use super::*;
fn reset(){for b in [&USED,&ACTIVE,&FRAME_VALID,&IN_TIMER,&DONE,&RUNNING,&FIRED]{b.store(false,Relaxed)}for a in [&EPOCH,&DUE,&PC,&PSTATE,&IRQ_NS,&START,&END,&CPU,&CLOCK,&EVENT]{a.store(0,Relaxed)}}
fn trial(mode:u64)->bool{reset();let work=prepare().unwrap();EVENT.store(mode,Relaxed);RUNNING.store(true,Relaxed);match std::panic::catch_unwind(std::panic::AssertUnwindSafe(||run(work,1,100_000_000))){Ok(())=>true,Err(p)=>{assert_eq!(p.downcast_ref::<&str>(),Some(&"terminal"));false}}}
#[test]fn same_original_epoch_urgent_timer_completes_before_freeze(){assert!(trial(1));assert!(DONE.load(Relaxed));assert_eq!(PC.load(Relaxed),0x1234);assert_eq!(PSTATE.load(Relaxed),0x385);assert_eq!(END.load(Relaxed),100_000_003);assert!(!ACTIVE.load(Relaxed));assert!(!IN_TIMER.load(Relaxed));assert!(prepare().is_err());}
#[test]fn ordinary_delivery_cannot_pass(){assert!(!trial(2));}
#[test]fn missing_preentry_marker_cannot_pass(){assert!(!trial(3));}
#[test]fn wrong_saved_pstate_cannot_pass(){assert!(!trial(4));}
#[test]fn wrong_cpu_cannot_pass(){assert!(!trial(5));}
#[test]fn ipi_pending_or_missing_low_cannot_pass(){assert!(!trial(6));assert!(!trial(12));}
#[test]fn early_source_not_due_cannot_pass(){assert!(!trial(7));}
#[test]fn wrong_epoch_cannot_pass(){assert!(!trial(8));}
#[test]fn replacement_deadline_cannot_pass(){assert!(!trial(9));}
#[test]fn second_generation_cannot_pass(){assert!(!trial(10));}
#[test]fn high_write_cannot_pass(){assert!(!trial(11));}
#[test]fn timeout_cannot_pass(){assert!(!trial(13));}
#[test]fn later_irq_cannot_overwrite_frozen_frame(){assert!(trial(15));assert_eq!(PC.load(Relaxed),0x1234);assert_eq!(IRQ_NS.load(Relaxed),100_000_001);}
#[test]fn wrong_epoch_or_expired_at_start_parks(){reset();let work=prepare().unwrap();assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(||run(work,2,100_000_000))).is_err());assert!(!DONE.load(Relaxed));}

#[test]fn missing_enclosing_scope_cannot_pass(){assert!(!trial(16));}
#[test]fn future_readback_or_regressed_clock_cannot_pass(){assert!(!trial(14));}
