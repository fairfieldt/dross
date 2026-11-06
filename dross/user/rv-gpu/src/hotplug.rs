//! Repeatable USB removal without a person: switches port power off and on, and after each cycle requires the
//! driver's own accounting to return exactly to where it started.
use super::*;
use usbd::driver::{Attached,Place,Usage};

const CYCLES:u32=match option_env!("DROSS_RV_USB_CYCLES") {Some(_)=>3,None=>100};
const GONE_MS:u64=5000;
const BACK_MS:u64=15000;
/// The hub's status change endpoint gets this long to report a change before the test looks for itself.
const REPORT_MS:u64=1000;

enum Phase {Settle,Off,On}
pub struct Soak {
    targets:Vec<Attached>,baseline:Usage,cycle:u32,cycles:u32,at:usize,phase:Phase,
    deadline:u64,started:u64,next_check:u64,disk:Option<u32>,
    /// Changes the test had to find by asking the port.
    pub missed_reports:u32,
}
impl Soak {
    pub fn new(usb:&mut UsbHost,cycles:u32)->Self {
        let attached=usb.attached();
        for a in &attached {println!("rv-hotplug: slot {} {:08x} at {:?}, hub {}, switchable {}",a.slot,a.id,a.place,a.hub,a.switchable);}
        // A switchable hub takes its children with it, and their ports go with it, so leaves and hubs are both targets.
        let targets:Vec<_>=attached.into_iter().filter(|a|a.switchable).collect();
        let disk=disk_crc(usb);
        Self{targets,baseline:usb.usage(),cycle:0,cycles,at:0,phase:Phase::Settle,deadline:sys::after_ms(500),started:0,next_check:0,disk,missed_reports:0}
    }
    pub fn has_targets(&self)->bool {!self.targets.is_empty()}
    /// One step of the test, without blocking. Some(true) once every cycle passed; Some(false) on a failure.
    pub fn tick(&mut self,usb:&mut UsbHost)->Option<bool> {
        let now=sys::clock();
        let place=self.targets.get(self.at)?.place;
        match self.phase {
            Phase::Settle=>{
                if now<self.deadline {return None;}
                println!("rv-hotplug: cycle {} power off {place:?}",self.cycle);
                usb.set_power(place,false);
                self.phase=Phase::Off;self.started=now;self.deadline=sys::after_ms(GONE_MS);self.next_check=sys::after_ms(REPORT_MS);
            }
            Phase::Off=>{
                if now>=self.next_check {usb.check_port(place);self.missed_reports+=1;self.next_check=u64::MAX;}
                if usb.usage().devices<self.baseline.devices {
                    let during=if self.disk.is_some() && !usb.attached().iter().any(|a|a.place==place) && usb.storage_geometry().is_none() {
                        let mut block=alloc::vec![0;512];
                        Some(usb.storage_read(0,&mut block))
                    }else{None};
                    println!("rv-hotplug: gone in {} ms, usage {:?}, disk read while gone {during:?}",(sys::clock()-self.started)/1_000_000,usb.usage());
                    usb.set_power(place,true);
                    self.phase=Phase::On;self.started=sys::clock();self.deadline=sys::after_ms(BACK_MS);self.next_check=sys::after_ms(REPORT_MS*4);
                }else if now>self.deadline {
                    println!("rv-hotplug: FAIL no removal seen; usage {:?}",usb.usage());
                    usb.set_power(place,true);
                    return Some(false);
                }
            }
            Phase::On=>{
                if now>=self.next_check {usb.check_port(place);self.missed_reports+=1;self.next_check=u64::MAX;}
                let usage=usb.usage();
                if usage==self.baseline {
                    let crc=disk_crc(usb);
                    println!("rv-hotplug: back in {} ms, usage {usage:?}, disk CRC {crc:08x?}",(sys::clock()-self.started)/1_000_000);
                    if crc!=self.disk {println!("rv-hotplug: FAIL disk read changed from {:08x?}",self.disk);return Some(false);}
                    self.at+=1;
                    if self.at==self.targets.len() {
                        self.at=0;self.cycle+=1;
                        if self.cycle==self.cycles {return Some(true);}
                        // A hub target replaces its children's slots, so look again.
                        self.targets=usb.attached().into_iter().filter(|a|a.switchable).collect();
                    }
                    self.phase=Phase::Settle;self.deadline=sys::after_ms(200);
                }else if now>self.deadline {
                    println!("rv-hotplug: FAIL not back; usage {usage:?}, wanted {:?}",self.baseline);
                    return Some(false);
                }
            }
        }
        None
    }
}
fn disk_crc(usb:&mut UsbHost)->Option<u32> {
    usb.storage_geometry()?;
    let mut block=alloc::vec![0;512];
    usb.storage_read(0,&mut block).ok()?;
    Some(atom::crc32(&block))
}
/// Runs for `ms` and prints each input endpoint's reports over that time.
fn report_rates(usb:&mut UsbHost,what:&str,ms:u64) {
    let before=usb.input_reports();
    let end=sys::after_ms(ms);
    while sys::clock()<end {usb.poll();usb.wait(sys::after_ms(10));}
    for (slot,dci,count) in usb.input_reports() {
        let earlier=before.iter().find(|b|(b.0,b.1)==(slot,dci)).map_or(0,|b|b.2);
        println!("rv-hotplug: {what}: slot {slot} endpoint {dci}: {} reports in {ms} ms",count-earlier);
    }
}
pub fn acceptance(usb:&mut UsbHost) {
    report_rates(usb,"from boot",3000);
    let mut soak=Soak::new(usb,CYCLES);
    if !soak.has_targets() {println!("rv-hotplug: FAIL no port with switchable power");return;}
    let started=soak.baseline;
    println!("rv-hotplug: baseline {started:?}");
    loop {
        usb.poll();
        let was=soak.cycle;
        let result=soak.tick(usb);
        if soak.cycle!=was {report_rates(usb,"after a cycle",1000);}
        if let Some(passed)=result {
            if passed {
                if usb.storage_geometry().is_some() {storage::acceptance(usb);}
                println!("rv-hotplug: {CYCLES} cycles, usage back to {:?}, {} reports missed PASS",usb.usage(),soak.missed_reports);
            }
            break;
        }
        usb.wait(sys::after_ms(10));
    }
}
