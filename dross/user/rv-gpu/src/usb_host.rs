//! FU740 host for the existing native USB engine. Exclusive platform ownership
//! and explicit physical-DMA authority; no IOMMU fallback or storage service.
use super::*;
use dross_rt::pci::{DmaSpace,IrqEvent,Info,Mmio};
use usbd::driver::{Attached,Native,Place,StorageError,Usage};
pub struct UsbHost {
    native:Option<Native>,broker:PciBroker,_mmio:Mapping,
    target:Handle,authority:Handle,bdf:u16,command:u16,cap:u16,control:u16,
    saved_msi:[u32;4],bridges:Vec<(u16,u16)>,
}
impl UsbHost {
    pub fn start(boot:&Bootstrap,seat:Option<Handle>,width:u32,height:u32)->Self {
        Self::start_on(boot,PciBroker::claim(boot),seat,width,height)
    }
    pub fn start_storage(boot:&Bootstrap,seat:Option<Handle>,width:u32,height:u32)->Self {
        Self::start_storage_on(boot,PciBroker::claim(boot),seat,width,height)
    }
    pub fn start_on(boot:&Bootstrap,broker:PciBroker,seat:Option<Handle>,width:u32,height:u32)->Self {
        Self::start_with_storage(boot,broker,seat,width,height,false)
    }
    pub fn start_storage_on(boot:&Bootstrap,broker:PciBroker,seat:Option<Handle>,width:u32,height:u32)->Self {
        Self::start_with_storage(boot,broker,seat,width,height,true)
    }
    fn start_with_storage(boot:&Bootstrap,broker:PciBroker,seat:Option<Handle>,width:u32,height:u32,storage:bool)->Self {
    let authority=boot.handle("resource/dma-physical").expect("trusted DMA authority");
    let mut host=broker.lock();
    let mut usb = None;
    let mut bridges = Vec::new();
    let mut buses = [false; 256];
    buses[0] = true;
    for bus in 0..256u16 {
        if !buses[bus as usize] {
            continue;
        }
        for device in 0..32u16 {
            for function in 0..8u16 {
                let bdf = bus << 8 | device << 3 | function;
                let id = host.read32(bdf, 0).unwrap();
                if id & 0xffff == 0xffff {
                    if function == 0 {
                        break;
                    } else {
                        continue;
                    }
                }
                let class = host.read32(bdf, 8).unwrap() >> 8;
                if class >> 8 == 0x0604 {
                    let route = host.read32(bdf, 0x18).unwrap();
                    let secondary = (route >> 8 & 255) as usize;
                    let subordinate = (route >> 16 & 255) as usize;
                    if secondary > bus as usize && secondary <= subordinate {
                        buses[secondary] = true;
                        bridges.push((bdf, secondary, subordinate));
                    }
                }
                if id == 0x11421b21 && class == 0x0c0330 {
                    usb = Some(bdf);
                }
                if function == 0 && host.read32(bdf, 12).unwrap() & (0x80 << 16) == 0 {
                    break;
                }
            }
        }
    }
    let bdf = usb.expect("ASMedia xHCI function");
    let bus = bar_address(&mut host, bdf, 0);
    let (cpu, resource) = (0..boot.value_u64("windows").unwrap())
        .find_map(|i| {
            let key = format!("window/{i}");
            let (cpu, len) = pair(boot, &key);
            let pci = boot.value_u64(&format!("bus-window/{i}")).unwrap();
            designware::translate(pci, cpu, len, bus, 65536)
                .map(|at| (at, boot.handle(&format!("resource/{key}")).unwrap()))
        })
        .expect("xHCI BAR in delegated window");
    let m = Mapping::new(resource, cpu, 65536, true);

    let command=host.read32(bdf,4).unwrap() as u16;
    host.write16(bdf,4,(command|2|0x400)&!4).unwrap();
    let op=m.read(0)&255;
    assert_eq!(m.read(op+4)&1,1,"firmware xHCI halted");
    let saved_msi=[broker.read_msi(0x820),broker.read_msi(0x824),broker.read_msi(0x828),broker.read_msi(0x82c)];
    assert_eq!(saved_msi[2],0,"MSI receiver must be unowned");
    let mut cap=host.read32(bdf,0x34).unwrap()&0xfc;
    let mut found=None;
    for _ in 0..48 {
        if cap<0x40 {break;}
        let header=host.read32(bdf,cap as u16).unwrap();
        if header&255==5 {found=Some((cap as u16,(header>>16) as u16));break;}
        cap=header>>8&0xfc;
    }
    let(cap,control)=found.expect("MSI capability");assert_eq!(control&1,0);
    let(target,physical)=sys::dma_buffer_create(authority,4096).unwrap();
    broker.write_msi(0x828,0);broker.write_msi(0x82c,u32::MAX);broker.write_msi(0x830,1);
    broker.write_msi(0x820,physical as u32);broker.write_msi(0x824,(physical>>32)as u32);
    host.write32(bdf,cap+4,physical as u32).unwrap();
    let data=if control&0x80!=0 {host.write32(bdf,cap+8,(physical>>32)as u32).unwrap();cap+12}else{cap+8};
    host.write16(bdf,data,0).unwrap();host.write16(bdf,cap+2,(control&!0x70)|1).unwrap();
    let source=boot.value_u64("pcie-msi").expect("MSI source") as u32;
    let notification=sys::notify_create().unwrap();
    let irq=unsafe{IrqEvent::designware_msi(boot.handle("resource/pcie-msi").unwrap(),source,notification,broker.msi_status_address())}.unwrap();
    broker.write_msi(0x828,1);broker.write_msi(0x82c,!1);
    let ancestors:Vec<_>=bridges.iter().filter(|&&(_,s,e)|s<=(bdf>>8)as usize&&(bdf>>8)as usize<=e)
        .map(|&(b,_,_)|(b,host.read32(b,4).unwrap()as u16)).collect();
    let id=host.read32(bdf,0).unwrap();
    let info=Info{bdf,vendor:id as u16,device:(id>>16)as u16,class:0x0c0330,..Default::default()};
    let view=unsafe{Mmio::from_mapping(m.memory,m.base,m.len as usize)};
    let space=unsafe{DmaSpace::trusted_physical(authority)};
    let enable=||{
        for &(bridge,old) in &ancestors {host.write16(bridge,4,old|6).unwrap();}
        host.write16(bdf,4,command|6|0x400).unwrap();
    };
    let native=unsafe{if storage {
        Native::start_storage(info,view,space,irq,enable,seat,width,height)
    }else{Native::start(info,view,space,irq,enable,seat,width,height)}};

    drop(host);
    Self{native:Some(native),broker,_mmio:m,target,authority,bdf,command,cap,control,saved_msi,bridges:ancestors}
    }
    pub fn storage_geometry(&self)->Option<(u32,u64)>{self.native.as_ref().unwrap().storage_geometry()}
    pub fn storage_read(&mut self,lba:u64,out:&mut[u8])->Result<(),StorageError>{self.native.as_mut().unwrap().storage_read(lba,out)}
    pub fn storage_write(&mut self,lba:u64,data:&[u8])->Result<(),StorageError>{self.native.as_mut().unwrap().storage_write(lba,data)}
    pub fn storage_flush(&mut self)->Result<(),StorageError>{self.native.as_mut().unwrap().storage_flush()}
    pub fn storage_bind(&self,ch:Handle)->Result<(),dross_rt::Error>{self.native.as_ref().unwrap().storage_bind(ch)}
    pub fn storage_serve(&mut self,ch:Handle,shared:&mut bool,view:Option<(u64,u64)>)->Result<(),dross_rt::Error>{self.native.as_mut().unwrap().storage_serve(ch,shared,view)}
    pub fn poll(&mut self){self.native.as_mut().unwrap().poll();}
    pub fn wait(&self,deadline:u64){self.native.as_ref().unwrap().wait(deadline);}
    pub fn seen(&self)->(bool,bool,bool,bool){self.native.as_ref().unwrap().seen()}
    pub fn usage(&self)->Usage{self.native.as_ref().unwrap().usage()}
    pub fn input_reports(&self)->Vec<(u8,u8,u32)>{self.native.as_ref().unwrap().input_reports()}
    pub fn attached(&self)->Vec<Attached>{self.native.as_ref().unwrap().attached()}
    pub fn set_power(&mut self,place:Place,on:bool){self.native.as_mut().unwrap().set_power(place,on);}
    pub fn check_port(&mut self,place:Place){self.native.as_mut().unwrap().check_port(place);}
    pub fn stop(mut self){
        let mut host=self.broker.lock();
        self.native.take().unwrap().stop(||{
            host.write16(self.bdf,4,(self.command|2|0x400)&!4).unwrap();
            assert_eq!(host.read32(self.bdf,4).unwrap()&4,0,"bus mastering off");
            self.broker.write_msi(0x82c,u32::MAX);self.broker.write_msi(0x828,0);self.broker.write_msi(0x830,1);
            host.write16(self.bdf,self.cap+2,self.control&!1).unwrap();
        });
        for &(bridge,old)in &self.bridges {host.write16(bridge,4,old).unwrap();}
        for(offset,value)in [(0x820,self.saved_msi[0]),(0x824,self.saved_msi[1]),(0x828,self.saved_msi[2]),(0x82c,self.saved_msi[3])]{self.broker.write_msi(offset,value);}
        sys::dma_buffer_reclaim(self.authority,self.target).unwrap();sys::close(self.target).unwrap();
    }
}
