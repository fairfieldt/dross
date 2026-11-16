//! One strict O2/card owner. Only the exact GPT data partition reaches fsd.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::format;
use dross_rt::{Handle,Error,sys,println,bootstrap::{Bootstrap,Builder},pci::Pci};
use sha2::{Digest,Sha256};
use sdhcid::{native::{O2,valid_info},layout,reg};
dross_rt::main!(main);
const SOURCE:&str=env!("DROSS_BUILD_SHA");
type Result<T>=core::result::Result<T,Error>;
fn required(b:&Bootstrap,n:&str)->Result<Handle>{b.handle(n).ok_or(Error::NotFound)}
fn worker(b:&Bootstrap)->Result<()> {
 let pci=Pci::with_timeout(required(b,"pci")?,2_000);
 let mut o=O2::open(&pci,0x0200)?;let view=o.data_view()?;
 let scr=o.controller.allow_writes(&o.identity,view.start,view.blocks).map_err(|_|Error::AccessDenied)?;
 println!("sdhcid: permit fixed data start={} blocks={} SCR={scr:02x?}",view.start,view.blocks);
 let O2{controller,device,saved,..}=o;
 let run=dross_rt::service::Service::from(b);let mut service=sdhcid::service::Service::new(controller,required(b,"block")?,Some((view.start,view.blocks)),run.start())?.with_stop(&run)?;
 service.serve()?;
 let mmio=&service.controller.host().0;
 if mmio.read32(reg::SIGNAL_ENABLE)!=0 || mmio.read16(reg::CLOCK)!=0 || mmio.read8(reg::POWER)!=0{return Err(Error::Busy);}
 device.config_write(4,2,saved&!4)?;
 if device.config_read(4,2)?&4!=0{return Err(Error::Busy);}
 println!("sdhcid: client closed/sync/clockoff/poweroff/IRQoff/BMEoff PASS");Ok(())
}
fn owner(b:&Bootstrap)->Result<()> {
 let image=required(b,"self-image")?;let bytes=b.value_u64("module-bytes").ok_or(Error::InvalidArgs)?;
 let size=sys::mem_size(image)?;if !(4096..=8<<20).contains(&bytes) || bytes.next_multiple_of(4096)!=size{return Err(Error::InvalidArgs);}
 let at=sys::vm_map(image,0,size,0,dross_rt::abi::vm::READ)?;
 let hash=format!("{:x}",Sha256::digest(unsafe{core::slice::from_raw_parts(at as *const u8,bytes as usize)}));sys::vm_unmap(at,size)?;
 if b.value("module-sha")!=Some(hash.as_str()){return Err(Error::InvalidArgs);}
 println!("sdhcid: RAM self-image bytes={bytes} sha256={hash}");
 let peer=required(b,"pci")?;let pci=Pci::with_timeout(peer,2_000);
 let infos=pci.list()?;let cards:alloc::vec::Vec<_>=infos.iter().filter(|i|i.class>>8==0x0805).collect();
 if cards.len()!=1 || !valid_info(cards[0]){return Err(Error::AccessDenied);}
 let account=sys::account_child(Handle(0),32<<20)?;
 let seed=Builder::default().handle("pci",sys::dup(peer,dross_rt::abi::rights::ALL)?)
  .handle("block",required(b,"block")?).value("source",SOURCE).value("role","block");
    // Under an init `service` line, the run's stop channel and number go to the worker, which serves the card and stops it
    // when init asks (sdhcid::service::Service::with_stop).
    let run=dross_rt::service::Service::from(b);
    let seed=match run.stop_channel(){Some(stop)=>seed.handle("service/stop",sys::dup(stop,dross_rt::abi::rights::ALL)?).value("service-start",&format!("{}",run.start())),None=>seed};
 let child=dross_rt::bootstrap::spawn_in(account,image,"sd-data-block",seed,u64::MAX)?;
 if sys::process_wait(child,dross_rt::FOREVER)?!=0{return Err(Error::Busy);}
 pci.release(0x0200,child)?;sys::close(child)?;
 let until=sys::after_ms(1_000);let charged=loop{let n=sys::account_info(account)?[0];if n==0 || sys::clock()>=until{break n;}sys::yield_now();};
 if charged!=0{
        // Under a service stop fsd still maps the block window this run made until it reaches the next run:
        // that memory, and only that, can remain charged.
        if !run.supervised(){return Err(Error::Busy);}
        println!("sdhcid: {charged} bytes still charged at the service stop (the block window the client maps)");
    }sys::close(account)?;
 println!("sdhcid: stopped child0/released/process-closed/account {charged} PASS source={SOURCE} uuid={}",layout::FS_UUID);Ok(())
}
fn main(h:Handle)->i32{
 let b=Bootstrap::read(h).expect("SD bootstrap");let _=sys::close(h);
 println!("sdhcid: source={SOURCE} role={}",b.value("role").unwrap_or("owner"));
 let r=if b.value("source")!=Some(SOURCE){Err(Error::InvalidArgs)}else if b.value("role")==Some("block"){worker(&b)}else{owner(&b)};
 if let Err(e)=r{println!("sdhcid: FAILED {e:?}; retain PCI owner until independent reset");let n=sys::notify_create().expect("hold");loop{let _=sys::notify_wait(n,sys::after_ms(1_000));}}0
}
