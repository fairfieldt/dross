//! Private-channel xHCI save/restore acceptance. The SSH observer separately
//! verifies Ethernet recovery; devices and DMA mappings remain owned by usbd.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Handle,bootstrap::Bootstrap,println,sys};
dross_rt::main!(main);
fn main(h:Handle)->i32{
 let b=Bootstrap::read(h).expect("USB PM bootstrap");let _=sys::close(h);
 for name in ["usb0","usb1"] {
  if b.value("controller").is_some_and(|chosen|chosen!=name){continue;}
  let ch=b.handle(name).expect("private power channel");
  let request=[b'U',b'P',b'M',b'1',3,1,0,0];
  sys::channel_write(ch,&request,&[]).expect("USB cycle request");
  let mut response=[0;16];
  let got=sys::channel_read(ch,&mut response,&mut [],sys::after_ms(5000));
  if got!=Ok((16,0)) || &response[..4]!=b"UPM1" || response[4]!=1 || response[5]!=0 || response[8..]!=[0;8] {
   println!("usb-pmcheck: {name} failed {got:?} {response:02x?}");return 1;
  }
  println!("usb-pmcheck: {name} retained controller cycle acknowledged");
 }
 println!("usb-pmcheck: requested controllers restored; external input/network check required");0
}
