//! Disposable OVMF fixture only. Never install this executable on physical hardware.
#![no_std]
#![no_main]
extern crate alloc;
#[path = "../../src/return_policy.rs"] mod return_policy;
#[path = "../../src/boot_return.rs"] mod boot_return;
use alloc::{vec, vec::Vec, format};
use uefi::{boot, cstr16, prelude::*, runtime::{self, VariableAttributes as A, VariableVendor as V}};
use uefi::proto::{device_path::DevicePath, loaded_image::LoadedImage};
const ATTR: A = A::from_bits_retain(7);
const VENDOR: V = V(uefi::guid!("162dd2d3-a211-4fd1-8ead-2603c88aad22"));
fn note(text:&str) {
    for b in text.bytes().chain(core::iter::once(b'\n')) {
        unsafe {core::arch::asm!("out dx, al",in("dx")0x3f8u16,in("al")b,options(nomem,nostack));}
    }
}
fn get(name:&uefi::CStr16)->Vec<u8>{
    let (b,a)=runtime::get_variable_boxed(name,&V::GLOBAL_VARIABLE).unwrap();
    let mut raw=a.bits().to_le_bytes().to_vec();raw.extend_from_slice(&b);raw
}
fn set(name:&uefi::CStr16,b:&[u8]){runtime::set_variable(name,&V::GLOBAL_VARIABLE,ATTR,b).unwrap();}
fn absent(){assert_eq!(runtime::get_variable_boxed(cstr16!("BootNext"),&V::GLOBAL_VARIABLE).unwrap_err().status(),Status::NOT_FOUND);}
fn entry(path:&str)->Vec<u8>{
    let image=boot::open_protocol_exclusive::<LoadedImage>(boot::image_handle()).unwrap();
    let device=boot::open_protocol_exclusive::<DevicePath>(image.device().unwrap()).unwrap();
    let mut dp=device.as_bytes()[..device.as_bytes().len()-4].to_vec();
    let utf:Vec<u16>=path.encode_utf16().chain(core::iter::once(0)).collect();
    dp.extend_from_slice(&[4,4]);dp.extend_from_slice(&((4+utf.len()*2) as u16).to_le_bytes());
    for word in utf {dp.extend_from_slice(&word.to_le_bytes());}dp.extend_from_slice(&[127,255,4,0]);
    let mut out=1u32.to_le_bytes().to_vec();out.extend_from_slice(&(dp.len() as u16).to_le_bytes());
    out.extend_from_slice(&[b'T',0,0,0]);out.extend_from_slice(&dp);out
}
fn policy()->Vec<u8>{
    let a=get(cstr16!("BootD032"));let b=get(cstr16!("BootD033"));
    let mut p=return_policy::MAGIC.to_vec();p.extend_from_slice(&[0x71;16]);
    p.extend_from_slice(&0xd032u16.to_le_bytes());p.extend_from_slice(&0xd033u16.to_le_bytes());
    p.extend_from_slice(&(a.len() as u32).to_le_bytes());p.extend_from_slice(&(b.len() as u32).to_le_bytes());p.extend(a);p.extend(b);p
}
fn module(bytes:&mut [u8])->bootinfo::Module{
    let mut m=bootinfo::Module{name:[0;32],phys:bytes.as_mut_ptr() as u64,size:bytes.len() as u64};m.name[..11].copy_from_slice(b"boot.return");m
}
fn stage(n:u8){runtime::set_variable(cstr16!("DrossReturnFixture"),&VENDOR,ATTR,&[n]).unwrap();}
#[entry]
fn main()->Status{
    uefi::helpers::init().unwrap();
    let stage_now=runtime::get_variable_boxed(cstr16!("DrossReturnFixture"),&VENDOR).map(|(b,_)|b[0]).unwrap_or(0);
    if stage_now==0 {
        note("fixture setup");
        set(cstr16!("BootD032"),&entry("\\EFI\\BOOT\\BOOTX64.EFI"));
        set(cstr16!("BootD033"),&entry("\\EFI\\DROSS\\RETURN.EFI"));
        // Deliberately default to Dross. Only the candidate's BootNext can select return.
        set(cstr16!("BootOrder"),&0xd032u16.to_le_bytes());
        set(cstr16!("BootNext"),&0xd032u16.to_le_bytes());stage(1);
        runtime::reset(runtime::ResetType::COLD,Status::SUCCESS,None);
    }
    if stage_now==1 {
        assert_eq!(&get(cstr16!("BootCurrent"))[4..],&0xd032u16.to_le_bytes());absent();
        let before_order=get(cstr16!("BootOrder"));let before_current=get(cstr16!("BootD032"));let before_target=get(cstr16!("BootD033"));
        boot_return::prepare(&mut []).unwrap();absent();
        let mut malformed=policy();malformed[0]=0;
        assert!(boot_return::prepare(&mut [module(&mut malformed)]).is_err());absent();
        let mut wrong=policy();wrong[24]=0x31;
        assert!(boot_return::prepare(&mut [module(&mut wrong)]).is_err());absent();
        set(cstr16!("BootNext"),&0xd033u16.to_le_bytes());
        let mut bytes=policy();assert!(boot_return::prepare(&mut [module(&mut bytes)]).is_err());
        assert_eq!(get(cstr16!("BootNext")),vec![7,0,0,0,0x33,0xd0]);
        runtime::set_variable(cstr16!("BootNext"),&V::GLOBAL_VARIABLE,A::empty(),&[]).unwrap();
        let mut bytes=policy();let mut modules=[module(&mut bytes)];boot_return::prepare(&mut modules).unwrap();
        assert_eq!(modules[0].name(),"boot.return.status");
        assert_eq!(core::str::from_utf8(&bytes[..modules[0].size as usize]).unwrap(),format!("boot-return-v1 {} D032 D033 armed","71".repeat(16)));
        assert_eq!(get(cstr16!("BootNext")),vec![7,0,0,0,0x33,0xd0]);
        assert_eq!(get(cstr16!("BootOrder")),before_order);assert_eq!(get(cstr16!("BootD032")),before_current);assert_eq!(get(cstr16!("BootD033")),before_target);
        stage(2);note("fixture policy and rejection checks passed; ExitBootServices then CF9 reset");
        unsafe {let _map=boot::exit_boot_services(None);core::arch::asm!("out dx, al",in("dx")0xcf9u16,in("al")6u8,options(nomem,nostack));}
        loop {core::hint::spin_loop();}
    }
    assert_eq!(stage_now,2);assert_eq!(&get(cstr16!("BootCurrent"))[4..],&0xd033u16.to_le_bytes());absent();
    let order=get(cstr16!("BootOrder"));
    assert!(order.starts_with(&[7,0,0,0,0x32,0xd0]));
    assert_eq!(&get(cstr16!("BootD032"))[4..],entry("\\EFI\\BOOT\\BOOTX64.EFI"));
    assert_eq!(&get(cstr16!("BootD033"))[4..],entry("\\EFI\\DROSS\\RETURN.EFI"));
    note(&format!("OVMF_RETURN_LIFECYCLE_PASS BootCurrent=D033 BootNext=absent BootOrderRaw={order:02x?}"));
    unsafe {core::arch::asm!("out dx, eax",in("dx")0xf4u16,in("eax")0x10u32,options(nomem,nostack));}
    Status::SUCCESS
}
