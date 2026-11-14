use super::*;
use crate::board::irqsave::{IrqMutex,test_flags,test_set_flags};
use std::sync::{Arc,Barrier};
fn scope()->&'static Scope{Box::leak(Box::new(Scope::new(0x81120001,1)))}
#[test]fn legacy_delivery_ack_drop_keeps_original_mask_sequence(){let mut t=Table::new();t.resize(1000);let mut ops=Vec::new();let h=t.bind(8,17,1,None,|s,on|ops.push((s,on))).unwrap();assert_eq!(t.delivered(8),Some((17,1)));t.ack(h,|s,on|ops.push((s,on))).unwrap();t.remove(h,|s,on|ops.push((s,on)));assert_eq!(ops,[(8,true),(8,true),(8,false)]);}
#[test]fn data_binding_is_internal_masked_only_and_no_ack_can_activate_it(){let mut t=Table::new();t.resize(1000);let s=scope();t.reserve(s,&[782,793],|_,_|{}).unwrap();let mut ops=Vec::new();let h=t.bind(793,1,1,Some(Guard::masked_only(s)),|id,on|ops.push((id,on))).unwrap();assert_eq!(t.ack(h,|id,on|ops.push((id,on))),Err(Error::NotSupported));t.poison(s,&[782,793],|id,on|ops.push((id,on)));assert_eq!(t.ack(h,|id,on|ops.push((id,on))),Err(Error::AccessDenied));assert!(ops.iter().all(|(_,on)|!*on));}
#[test]fn aliased_late_ack_never_rearms_poisoned_future_guarded_binding(){let mut t=Table::new();t.resize(1000);let s=scope();t.reserve(s,&[782,793],|_,_|{}).unwrap();let guard=Guard{scope:s,identity:s.identity(),rearm:true};let mut ops=Vec::new();let h=t.bind(793,1,1,Some(guard),|id,on|ops.push((id,on))).unwrap();let alias=h;t.ack(h,|id,on|ops.push((id,on))).unwrap();t.delivered(793);t.poison(s,&[782,793],|id,on|ops.push((id,on)));let before=ops.len();assert_eq!(t.ack(alias,|id,on|ops.push((id,on))),Err(Error::AccessDenied));assert_eq!(ops.len(),before);}
#[test]fn stale_interrupt_ticket_cannot_ack_or_remove_replacement(){let mut t=Table::new();t.resize(1000);let a=t.bind(8,1,1,None,|_,_|{}).unwrap();t.remove(a,|_,_|{});let b=t.bind(8,2,2,None,|_,_|{}).unwrap();t.delivered(8);assert_eq!(t.ack(a,|_,_|panic!("stale rearm")),Err(Error::BadHandle));t.remove(a,|_,_|panic!("stale mask"));assert_eq!(t.delivered(8),Some((2,2)));t.ack(b,|_,on|assert!(on)).unwrap();}
#[test]fn wrong_scope_epoch_denies_without_poisoning_real_owner(){let mut t=Table::new();t.resize(1000);let s=scope();t.reserve(s,&[782,793],|_,_|{}).unwrap();let bad=Guard{scope:s,identity:Identity{scope:s.identity().scope,epoch:2},rearm:true};assert_eq!(t.bind(793,1,1,Some(bad),|_,_|panic!()),Err(Error::AccessDenied));assert!(!s.poisoned());let h=t.bind(793,1,1,Some(Guard::masked_only(s)),|_,_|{}).unwrap();assert_eq!(t.ack(h,|_,_|panic!()),Err(Error::NotSupported));}
#[test]fn poison_serializes_after_in_progress_ack_then_every_later_ack_denies(){
 let s=scope();let mut table=Table::new();table.resize(1000);table.reserve(s,&[782,793],|_,_|{}).unwrap();let h=table.bind(793,1,1,Some(Guard{scope:s,identity:s.identity(),rearm:true}),|_,_|{}).unwrap();let table=Arc::new(IrqMutex::new(table));let enter=Arc::new(Barrier::new(2));let release=Arc::new(Barrier::new(2));let ops=Arc::new(std::sync::Mutex::new(Vec::new()));
 let(a,b,c,d)=(table.clone(),enter.clone(),release.clone(),ops.clone());let ack=std::thread::spawn(move||a.lock().ack(h,|_,on|{assert_eq!(test_flags()&0xc0,0xc0);b.wait();c.wait();d.lock().unwrap().push(on)}));enter.wait();
 let(a,b)=(table.clone(),ops.clone());let poison=std::thread::spawn(move||a.lock().poison(s,&[793],|_,on|b.lock().unwrap().push(on)));release.wait();ack.join().unwrap().unwrap();poison.join().unwrap();assert_eq!(*ops.lock().unwrap(),[true,false]);assert_eq!(table.lock().ack(h,|_,_|panic!("late ACK")),Err(Error::AccessDenied));
}
#[test]fn fault_arm_is_checked_under_same_poison_order_and_never_reopens(){let mut t:Table<usize>=Table::new();t.resize(1000);let s=scope();t.reserve(s,&[782,793],|_,_|{}).unwrap();let mut ops=Vec::new();t.arm_kernel(s,782,|id,on|ops.push((id,on))).unwrap();t.poison(s,&[782],|id,on|ops.push((id,on)));assert_eq!(t.arm_kernel(s,782,|_,_|panic!()),Err(Error::AccessDenied));assert_eq!(ops,[(782,true),(782,false)]);}
#[test]fn irq_lock_restores_exact_caller_mask_after_unlock(){let lock=IrqMutex::new(1);for flags in[0,0x80,0x3c0]{test_set_flags(flags);{let mut guard=lock.lock();assert_eq!(test_flags(),flags|0xc0);*guard+=1;}assert_eq!(test_flags(),flags);}test_set_flags(0);}

#[test]fn reserved_identity_blocks_generic_raw_and_wrong_scope_paths(){
 let mut t=Table::new();t.resize(1000);let real=scope();let impostor=scope();t.reserve(real,&[782,793],|_,on|assert!(!on)).unwrap();
 assert_eq!(t.bind(793,1,1,None,|_,_|panic!("generic acquisition")),Err(Error::AccessDenied));
 assert_eq!(t.bind(793,1,1,Some(Guard::masked_only(impostor)),|_,_|panic!("wrong scope")),Err(Error::AccessDenied));
 assert_eq!(t.arm_legacy(782,|_,_|panic!("raw fault unmask")),Err(Error::AccessDenied));
 assert_eq!(t.arm_legacy(793,|_,_|panic!("raw data unmask")),Err(Error::AccessDenied));
 assert_eq!(t.arm_kernel(impostor,782,|_,_|panic!("wrong arm")),Err(Error::AccessDenied));
 assert_eq!(t.poison(impostor,&[782,793],|_,_|panic!("wrong mask")),Err(Error::AccessDenied));assert!(!real.poisoned());
 let mut masks=0;t.poison(real,&[782,793],|_,on|{assert!(!on);masks+=1}).unwrap();t.poison(real,&[782,793],|_,_|panic!("repeated mask")).unwrap();assert_eq!(masks,2);
}

#[test]fn existing_legacy_binding_blocks_all_or_nothing_reservation_then_later_raw_paths_deny(){
 let mut t=Table::new();t.resize(1000);let s=scope();
 let old=t.bind(824,1,1,None,|_,on|assert!(on)).unwrap();
 assert_eq!(t.reserve(s,&[781,782,793,824],|_,_|panic!("partial reservation")),Err(Error::Busy));
 t.arm_legacy(782,|_,on|assert!(on)).unwrap();
 t.delivered(824);t.ack(old,|_,on|assert!(on)).unwrap();t.remove(old,|_,on|assert!(!on));
 t.reserve(s,&[781,782,793,824],|_,on|assert!(!on)).unwrap();
 for source in [781,782,793,824] {
  assert_eq!(t.bind(source,1,1,None,|_,_|panic!("generic bind")),Err(Error::AccessDenied));
  assert_eq!(t.arm_legacy(source,|_,_|panic!("legacy unmask")),Err(Error::AccessDenied));
 }
 assert_eq!(t.ack(old,|_,_|panic!("old handle")),Err(Error::BadHandle));
}

#[test]fn granted_msi_binding_is_masked_until_ack_rearms_after_each_delivery_and_dies_with_its_scope(){
 let mut t=Table::new();t.resize(1000);let s=scope();t.reserve(s,&[782,793],|_,_|{}).unwrap();let mut ops=Vec::new();
 let h=t.bind(793,1,1,Some(Guard::rearmable(s)),|id,on|ops.push((id,on))).unwrap();assert_eq!(ops,[(793,false)]);
 t.ack(h,|id,on|ops.push((id,on))).unwrap();assert_eq!(t.delivered(793),Some((1,1)));t.ack(h,|id,on|ops.push((id,on))).unwrap();
 assert_eq!(ops,[(793,false),(793,true),(793,true)]);
 t.poison(s,&[782,793],|_,on|assert!(!on)).unwrap();assert_eq!(t.ack(h,|_,_|panic!("rearm after poison")),Err(Error::AccessDenied));
}
#[test]fn renew_reopens_a_poisoned_scope_but_never_an_old_binding(){
 let mut t:Table<usize>=Table::new();t.resize(1000);let s=scope();t.reserve(s,&[782,793],|_,_|{}).unwrap();
 assert_eq!(t.renew(s,&[782,793]),Err(Error::InvalidArgs),"only a poisoned scope renews");
 let old=t.bind(793,1,1,Some(Guard::rearmable(s)),|_,_|{}).unwrap();t.arm_kernel(s,782,|_,_|{}).unwrap();
 let _=t.poison(s,&[782,793],|_,_|{});let before=s.identity();
 let mut ops=Vec::new();t.renew(s,&[782,793]).unwrap();assert!(!s.poisoned());assert_ne!(s.identity(),before);
 assert_eq!(t.ack(old,|id,on|ops.push((id,on))),Err(Error::AccessDenied),"the old owner's binding stays dead");
 assert_eq!(t.bind(793,2,1,Some(Guard::rearmable(s)),|_,_|{}),Err(Error::Busy),"until its handle closes");
 t.remove(old,|id,on|ops.push((id,on)));let new=t.bind(793,2,1,Some(Guard::rearmable(s)),|_,_|{}).unwrap();
 t.ack(new,|id,on|ops.push((id,on))).unwrap();assert_eq!(ops,[(793,false),(793,true)]);
 assert_eq!(t.renew(scope(),&[782]),Err(Error::AccessDenied),"another scope cannot renew these sources");
}
