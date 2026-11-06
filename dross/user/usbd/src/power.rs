//! Retained xHCI controller state, following the xHCI 1.1 CSS/CRS protocol
//! used by Linux xhci_suspend/resume. Root ports enter U3 before saving.
//! The private coordinator channel is the only way to request a transition.
use super::{
    CMD_RUN, CONFIG, CRCR, DCBAAP, Handle, PORT_CONNECTED, PORT_ENABLED, PORT_KEEP, STS_HALTED,
    STS_NOT_READY, USBCMD, USBSTS, Xhci, println, sys,
};
use alloc::vec::Vec;
use dross_rt::{Error, pci::Device};

struct Saved {
    command: u32,
    notification: u32,
    dcbaa: u64,
    config: u32,
    iman: u32,
    imod: u32,
    erstsz: u32,
    erstba: u64,
    erdp: u64,
    ports: Vec<(usize, u32)>,
    pci_command: u32,
}
pub struct Power {
    pub channel: Handle,
    device: Device,
    saved: Option<Saved>,
    failed: bool,
    stage: &'static str,
}
fn wait(x: &Xhci, mask: u32, value: u32, ms: u64) -> Result<(), Error> {
    let end = sys::after_ms(ms);
    loop {
        let s = x.opr(USBSTS);
        if s == u32::MAX {
            return Err(Error::NotFound);
        }
        if s & mask == value {
            return Ok(());
        }
        if sys::clock() >= end {
            return Err(Error::TimedOut);
        }
        core::hint::spin_loop();
    }
}
fn read64(x:&Xhci,at:usize)->u64{x.m.read32(at) as u64|((x.m.read32(at+4) as u64)<<32)}
fn pause(ms: u64) {
    let n = sys::notify_create().unwrap();
    let _ = sys::notify_wait(n, sys::after_ms(ms));
    let _ = sys::close(n);
}
impl Power {
    pub fn new(channel: Handle, device: Device) -> Self {
        Self {
            channel,
            device,
            saved: None,
            failed: false,
            stage: "running",
        }
    }
    pub fn paused(&self) -> bool {
        self.saved.is_some() || self.failed
    }
    pub fn poll(&mut self, x: &mut Xhci) {
        let mut msg = [0; 8];
        let Ok((n, 0)) = sys::channel_read(self.channel, &mut msg, &mut [], sys::clock()) else {
            return;
        };
        if n != 8 || &msg[..4] != b"UPM1" {
            return;
        }
        let result = if self.failed {
            Err(Error::Busy)
        } else {
            match msg[4] {
                1 => self.suspend(x),
                2 => self.resume(x),
                3 => self.suspend(x).and_then(|()| {
                    pause(100);
                    self.resume(x)
                }),
                _ => Err(Error::InvalidArgs),
            }
        };
        if result.is_err() && self.saved.is_some() {
            println!("xhci power: {:04x} failed at {}, CMD {:#x} STS {:#x}",self.device.info.bdf,self.stage,x.opr(USBCMD),x.opr(USBSTS));
            for p in 1..=(x.m.read32(4)>>24) as usize {println!("xhci power: port {p} {:#x}",x.portsc(p));}
            self.failed = true;
            // An uncertain transition never resumes normal queue service.
            // Retain all backing and block further bus-master requests.
            let _=self.device.config_write(4,2,self.saved.as_ref().unwrap().pci_command&!4);
            x.opw(USBCMD,x.opr(USBCMD)&!CMD_RUN);
            x.m.write32(x.rt+0x20,x.m.read32(x.rt+0x20)&!2);
        }
        let mut reply = [0; 16];
        reply[..4].copy_from_slice(b"UPM1");
        reply[4] = msg[5];
        reply[5] = if self.failed {
            2
        } else {
            u8::from(self.saved.is_some())
        };
        reply[8..].copy_from_slice(&result.err().map_or(0i64, |e| e as i64).to_le_bytes());
        let _ = sys::channel_write(self.channel, &reply, &[]);
        println!(
            "xhci power: command {} state {} status {}",
            msg[4],
            reply[5],
            i64::from_le_bytes(reply[8..].try_into().unwrap())
        );
    }
    fn suspend(&mut self, x: &mut Xhci) -> Result<(), Error> {
        if self.saved.is_some() {
            return Err(Error::Busy);
        }
        let ir = x.rt + 0x20;
        let ports = (1..=(x.m.read32(4) >> 24) as usize)
            .filter_map(|p| {
                let s = x.portsc(p);
                (s & (PORT_CONNECTED | PORT_ENABLED) == PORT_CONNECTED | PORT_ENABLED)
                    .then_some((p, s))
            })
            .collect::<Vec<_>>();
        self.saved = Some(Saved {
            command: x.opr(USBCMD),
            notification: x.opr(0x14),
            dcbaa: read64(x,x.op + DCBAAP),
            config: x.opr(CONFIG),
            iman: x.m.read32(ir),
            imod: x.m.read32(ir + 4),
            erstsz: x.m.read32(ir + 8),
            erstba: read64(x,ir + 0x10),
            erdp: read64(x,ir + 0x18),
            ports,
            pci_command: self.device.config_read(4, 2)?,
        });
        self.stage="network cancel";
        x.network_suspend()?;
        self.stage="endpoints suspend";
        for slot in 1..x.contexts.len() {
            // Linux xhci_stop_device checks Running before Stop Endpoint,
            // including EP0 last. AMD SNPS requires this state check.
            for dci in (1..=31).rev() {
                let running=x.contexts[slot].as_ref().is_some_and(|c|c.read32(dci*x.ctx_size)&7==1);
                if running {
                    let event=x.try_command([0,0,0,15<<10 |(dci as u32)<<16 |1<<23 |(slot as u32)<<24],1000).ok_or(Error::TimedOut)?;
                    if super::code(&event)!=1{return Err(Error::Busy);}
                }
            }
        }
        self.stage="ports U3";
        for &(p, _) in &self.saved.as_ref().unwrap().ports {
            x.set_portsc(
                p,
                (x.portsc(p) & PORT_KEEP & !(15 << 5 | 7 << 25)) | 1 << 16 | 3 << 5,
            );
            let end = sys::after_ms(100);
            while x.portsc(p) & (15 << 5) != 3 << 5 {
                if sys::clock() >= end {
                    return Err(Error::TimedOut);
                }
                core::hint::spin_loop();
            }
        }
        self.stage="controller halt";
        x.opw(USBCMD, x.opr(USBCMD) & !CMD_RUN);
        wait(x, STS_HALTED, STS_HALTED, 100)?;
        // Stop completions moved the event consumer. Save its final pointer
        // after all commands, rather than replaying a stale ERDP on resume.
        let s=self.saved.as_mut().unwrap();
        s.iman=x.m.read32(ir);s.imod=x.m.read32(ir+4);
        s.erstsz=x.m.read32(ir+8);s.erstba=read64(x,ir+0x10);s.erdp=read64(x,ir+0x18);
        x.cmd.clear();
        self.stage="controller save";
        x.opw(USBCMD, x.opr(USBCMD) | 1 << 8);
        wait(x, 1 << 8, 0, 100)?;
        if x.opr(USBSTS) & (1 << 10 | 1 << 12) != 0 {
            return Err(Error::Busy);
        }
        x.m.write32(ir, x.m.read32(ir) & !2);
        self.device
            .config_write(4, 2, self.saved.as_ref().unwrap().pci_command & !4)?;
        println!("xhci power: controller saved, DMA stopped, all backing retained");
        Ok(())
    }
    fn resume(&mut self, x: &mut Xhci) -> Result<(), Error> {
        self.stage="controller ready";
        let s = self.saved.as_ref().ok_or(Error::Busy)?;
        wait(x, STS_NOT_READY, 0, 1000)?;
        // Caller guarantees that the original IOMMU domains are active first.
        self.device.config_write(4, 2, s.pci_command | 6)?;
        x.opw(USBCMD, s.command & !CMD_RUN);
        x.opw(0x14, s.notification);
        x.opw64(DCBAAP, s.dcbaa);
        x.opw(CONFIG, s.config);
        let ir = x.rt + 0x20;
        let write64 = |at, v: u64| {
            x.m.write32(at, v as u32);
            x.m.write32(at + 4, (v >> 32) as u32);
        };
        x.m.write32(ir + 8, s.erstsz);
        write64(ir + 0x10, s.erstba);
        write64(ir + 0x18, s.erdp);
        x.m.write32(ir + 4, s.imod);
        x.m.write32(ir, s.iman & !2);
        self.stage="controller restore";
        x.opw64(CRCR, x.cmd.buf.iova | 1);
        x.opw(USBCMD, (s.command & !CMD_RUN) | 1 << 9);
        // Real S3 loses the controller's saved state. As in Linux xhci_resume,
        // a failed restore means a reset and fresh enumeration: the devices
        // lost power too. DMA domain, MSI and client channels stay the same.
        let restored = wait(x, 1 << 9, 0, 100);
        if restored.is_err() || x.opr(USBSTS) & (1 << 10 | 1 << 12) != 0 {
            println!("xhci power: state not restored (STS {:#x}), reinitializing", x.opr(USBSTS));
            self.stage = "reinitialize";
            x.reinitialize()?;
            self.saved = None;
            self.stage = "running";
            println!("xhci power: controller reinitialized and ports enumerated");
            return Ok(());
        }
        self.stage="controller run";
        x.opw(USBCMD, s.command | CMD_RUN);
        wait(x, STS_HALTED, 0, 100)?;
        self.stage="ports resume";
        for &(p, old) in &s.ports {
            let speed = (old >> 10) & 15;
            let link = if speed >= 4 { 0 } else { 15 };
            x.set_portsc(
                p,
                (x.portsc(p) & PORT_KEEP & !(15 << 5)) | 1 << 16 | link << 5,
            );
        }
        pause(20);
        for &(p, _) in &s.ports {
            x.set_portsc(p, (x.portsc(p) & PORT_KEEP & !(15 << 5)) | 1 << 16);
        }
        for &(p, _) in &s.ports {
            let end = sys::after_ms(100);
            while x.portsc(p) & (15 << 5) != 0 {
                if sys::clock() >= end {
                    return Err(Error::TimedOut);
                }
                core::hint::spin_loop();
            }
            if x.portsc(p) & (PORT_CONNECTED | PORT_ENABLED) != PORT_CONNECTED | PORT_ENABLED {
                return Err(Error::Busy);
            }
        }
        // Root U0 does not prove that an external SuperSpeed hub's downstream
        // links have finished training. Linux 24a19b953e2a hub.c uses
        // USB_SS_PORT_U0_WAKE_TIME (200 ms) before downstream traffic resumes.
        if s.ports.iter().any(|&(_, old)| (old >> 10) & 15 >= 4) {
            pause(200);
            println!("xhci power: SuperSpeed wake delay elapsed");
        }
        x.m.write32(ir, s.iman | 2);
        self.stage="command ring proof";
        if x.try_command([0,0,0,23<<10],1000).is_none_or(|e|super::code(&e)!=1) {return Err(Error::Busy);}
        self.stage="hub/device resume proof";
        x.resume_hubs()?;
        x.refill_reset_hid();
        for (slot,context) in x.contexts.iter().enumerate() {
            if let Some(context)=context {
                for dci in 1..=31 {
                    let network=x.network.as_ref().is_some_and(|n|n.owns_endpoint(slot,dci));
                    if !network && context.read32(dci*x.ctx_size)&7==3 {x.doorbell(slot as u8,dci as u8);}
                }
            }
        }
        self.stage="network refill";
        x.network_resume()?;
        self.saved = None;
        self.stage="running";
        println!("xhci power: controller restored with original devices, rings and DMA domain");
        Ok(())
    }
}
