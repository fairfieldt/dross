#![no_std]
extern crate alloc;
#[cfg(target_arch="riscv64")]
pub mod host;
#[cfg(target_arch="riscv64")]
pub mod service;
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub enum BarError {Type,Unassigned,Size,Alignment}
/// Decode a firmware-assigned memory BAR and its sizing masks without inventing
/// an address or allocating PCI space. Bounds keep the HDA register view small.
pub fn bar(low:u32,high:u32,mask_low:u32,mask_high:u32)->Result<(u64,u64),BarError>{
    if low&1!=0 || !matches!(low&6,0|4){return Err(BarError::Type);}
    let wide=low&6==4;
    let address=(low&!15)as u64|if wide{(high as u64)<<32}else{0};
    if address==0{return Err(BarError::Unassigned);}
    let mask=(mask_low&!15)as u64|if wide{(mask_high as u64)<<32}else{0};
    let size=if wide{(!mask).checked_add(1)}else{(u32::MAX as u64^mask).checked_add(1)}.ok_or(BarError::Size)?;
    if !(0x100..=0x100000).contains(&size) || !size.is_power_of_two(){return Err(BarError::Size);}
    if address&(size-1)!=0{return Err(BarError::Alignment);}Ok((address,size))
}
/// Restore and drop display ownership only after HDA stop has established its
/// quiescence/BME-off proof. On error retain the display, including its Drop
/// rollback, until the caller performs a failed System halt.
pub fn finish_after_hda_stop<T,S,E,R>(mut display:T,stopped:Result<S,E>,restore:impl FnOnce(&mut T)->R)->Result<R,E>{
    match stopped{
        Ok(_)=>Ok(restore(&mut display)),
        Err(error)=>{core::mem::forget(display);Err(error)},
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]fn assigned_32_and_64_bit_bars(){
        assert_eq!(bar(0x50000000,0,0xffffc000,0),Ok((0x50000000,0x4000)));
        assert_eq!(bar(0x50000004,1,0xffffc004,0xffffffff),Ok((0x150000000,0x4000)));
    }
    #[test]fn invalid_or_unassigned_bars_never_authorize_mmio(){
        assert_eq!(bar(1,0,0,0),Err(BarError::Type));assert_eq!(bar(0,0,0xfffff000,0),Err(BarError::Unassigned));
        assert_eq!(bar(0x50000100,0,0xffffc000,0),Err(BarError::Alignment));assert_eq!(bar(0x50000000,0,0,0),Err(BarError::Size));
    }
    struct Display<'a>(&'a core::cell::Cell<u32>);
    impl Drop for Display<'_>{fn drop(&mut self){self.0.set(self.0.get()*10+2);}}
    #[test]fn unproven_hda_stop_never_restores_or_drops_display(){
        let events=core::cell::Cell::new(0);
        let result=finish_after_hda_stop(Display(&events),Err::<(),_>(7),|_|{events.set(1);});
        assert_eq!(result,Err(7));assert_eq!(events.get(),0);
    }
    #[test]fn proven_hda_stop_restores_before_display_drop(){
        let events=core::cell::Cell::new(0);
        let result=finish_after_hda_stop(Display(&events),Ok::<_,()>(()),|_|{events.set(1);42});
        assert_eq!(result,Ok(42));assert_eq!(events.get(),12);
    }
    #[test]fn display_restore_failure_still_propagates_after_hda_proof(){
        let events=core::cell::Cell::new(0);
        let result=finish_after_hda_stop(Display(&events),Ok::<_,()>(()),|_|{events.set(1);Err::<(),_>(9)});
        assert_eq!(result,Ok(Err(9)));assert_eq!(events.get(),12);
    }

}
