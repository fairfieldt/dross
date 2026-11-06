//! USB hub setup, port traversal, and the status change endpoint that reports later plugging and
//! unplugging. Register/descriptor facts checked against Linux 5619b098e2fb drivers/usb/core/hub.c,
//! host/xhci.c and usb/ch11.h.
use super::{DmaBuffer, Path, Ring, TRB_CONFIGURE_EP, TRB_EVALUATE, TRB_NORMAL, TRB_RESET_EP, TRB_SET_DEQUEUE, Xhci, code, interval_exponent, println, sys};
use crate::topology::{changed_ports, port_plan};
use alloc::vec::Vec;
use dross_rt::Error;
use crate::ecm_pm::{self, ParentPort, PortStatus, ResumeNode, RouteHost};

#[derive(Clone,Copy)]
pub(crate) struct Device {
    pub path: Path,
    pub speed: u32,
    pub parent: Option<(u8,u8)>,
    pub hub: bool,
    pub descriptor: [u8;18],
}

/// A hub's status change endpoint: one TD queued whenever the hub isn't being served.
pub(crate) struct Pipe {
    slot: u8,
    dci: u8,
    ports: u8,
    /// One TD of the endpoint's packet size: a shorter report ends it, and a full one never asks for more.
    length: u32,
    ring: Ring,
    report: DmaBuffer,
    /// For this hub's port status replies.
    scratch: DmaBuffer,
    errors: u8,
    /// wHubCharacteristics' power switching mode: 1 is per port.
    #[cfg_attr(not(target_arch="riscv64"),allow(dead_code))]
    pub(crate) power_switching: u8,
}

impl Pipe {
    pub(crate) fn owns(&self, slot: u8, dci: u8) -> bool {
        (self.slot, self.dci) == (slot, dci)
    }
    pub(crate) fn slot(&self) -> u8 {
        self.slot
    }
    #[cfg(target_arch="riscv64")]
    pub(crate) fn scratch_view(&self) -> DmaBuffer {
        self.scratch.view()
    }
    fn queue(&mut self) {
        let at = self.report.iova;
        self.ring.push([at as u32, (at >> 32) as u32, self.length, TRB_NORMAL << 10 | 1 << 5 | 1 << 2]);
    }
}

struct ResumeHost<'a> { x: &'a mut Xhci, buffer: &'a DmaBuffer, end: u64 }
impl ResumeHost<'_> {
    fn control(&mut self, slot:u8, setup:[u8;8], data:bool)->bool {
        self.x.control_bounded(slot,setup,data.then_some(self.buffer),self.end.min(sys::after_ms(500))).is_ok()
    }
}
impl RouteHost for ResumeHost<'_> {
    fn status(&mut self, hub:u8,port:u8)->Option<PortStatus> {
        if !self.control(hub,[0xa3,0,0,0,port,0,4,0],true) {return None;}
        let b=self.buffer.slice();
        let status=PortStatus {status:u16::from_le_bytes([b[0],b[1]]),changes:u16::from_le_bytes([b[2],b[3]])};
        println!("USB resume hub {hub} port {port}: status{:#06x} changes{:#06x}",status.status,status.changes);
        Some(status)
    }
    fn resume_port(&mut self,hub:u8,port:u8,superspeed:bool)->bool {
        // SS SetFeature(PORT_LINK_STATE,U0), USB2 ClearFeature(PORT_SUSPEND).
        self.control(hub,[0x23,if superspeed{3}else{1},if superspeed{5}else{2},0,port,0,0,0],false)
    }
    fn clear_change(&mut self,hub:u8,port:u8,feature:u8)->bool {
        self.control(hub,[0x23,1,feature,0,port,0,0,0],false)
    }
    fn probe(&mut self,slot:u8)->bool {
        let Some(device)=self.x.devices.get(slot as usize).and_then(|d|*d) else{return false;};
        if device.descriptor[8..12]==[0xd9,0x04,0x13,0x20] {
            println!("USB keyboard resume slot{slot}: before{:x?}",self.x.ep0_context(slot));
        }
        let status_request=[0x80,0,0,0,0,0,2,0];
        if !self.control(slot,status_request,true) {
            // Linux finish_port_resume reset-and-verifies a persistent device
            // after failed normal resume. Only an exactly completed STALL with
            // successful host cleanup and a complete HID-only snapshot qualifies.
            if self.x.completed_control_stall==Some((slot,status_request)) {
                return self.x.reset_hid_leaf(slot,self.buffer,self.end).is_ok();
            }
            return false;
        }
        let status=u16::from_le_bytes([self.buffer.slice()[0],self.buffer.slice()[1]]);
        if !self.control(slot,[0x80,6,0,1,0,0,18,0],true) {return false;}
        if self.buffer.slice()[..18]!=device.descriptor {return false;}
        println!("USB resume slot {slot}: EP0 present, device status{status:#06x}, route{:#x}",device.path.route);
        true
    }
    fn delay(&mut self,ms:u64)->bool {
        let end=sys::after_ms(ms);
        if end>self.end{return false;}
        self.x.delay_ms(ms);
        sys::clock()<=self.end
    }
}

impl Xhci {
    pub(crate) fn resume_hubs(&mut self)->Result<(),Error> {
        let mut nodes=Vec::new();
        for (slot,device) in self.devices.iter().enumerate() {
            let Some(device)=device else{continue;};
            if !device.hub && device.parent.is_none(){continue;}
            let parent=match device.parent {
                None=>None,
                Some((hub,port))=>{
                    let p=self.devices.get(hub as usize).and_then(|p|*p).ok_or(Error::NotFound)?;
                    Some(ParentPort{hub,port,superspeed:p.speed>=4})
                }
            };
            nodes.push(ResumeNode{slot:slot as u8,root:device.path.root,depth:device.path.depth,
                hub:device.hub,parent});
        }
        if nodes.is_empty(){return Ok(());}
        nodes.sort_unstable_by_key(|n|n.depth);
        // This allocation is retained in the controller even if a probe TD
        // times out. No uncertain transfer licenses buffer retirement/reuse.
        let buffer=match self.resume_scratch.take(){Some(b)=>b,None=>self.space.alloc(4096)?};
        let end=sys::after_ms(2000);
        let result=ecm_pm::resume_routes(&mut ResumeHost{x:self,buffer:&buffer,end},&nodes);
        self.resume_scratch=Some(buffer);
        if let Err(failure)=result {
            println!("USB resume tree: {:?} failed at slot{} port{} status{:?}",
                failure.stage,failure.slot,failure.port,failure.status);
            return Err(Error::Busy);
        }
        println!("USB resume tree: {} devices answered EP0",nodes.len());
        Ok(())
    }
    pub(crate) fn hub_port_feature(&mut self, slot: u8, port: u8, feature: u8, set: bool) -> bool {
        self.control(
            slot,
            [0x23, if set { 3 } else { 1 }, feature, 0, port, 0, 0, 0],
            None,
        )
    }
    fn hub_port_status(&mut self, slot: u8, port: u8, buf: &DmaBuffer) -> Option<(u16, u16)> {
        if !self.control(slot, [0xa3, 0, 0, 0, port, 0, 4, 0], Some(buf)) {
            return None;
        }
        let b = buf.slice();
        Some((
            u16::from_le_bytes([b[0], b[1]]),
            u16::from_le_bytes([b[2], b[3]]),
        ))
    }
    pub(crate) fn enumerate_hub(&mut self, slot: u8, path: Path, speed: u32, status_endpoint: Option<(u8, u16, u8)>) {
        let ss = speed >= 4;
        let buf = self.space.alloc(4096).expect("hub descriptor buffer");
        let kind = if ss { 0x2a } else { 0x29 };
        let len = if ss { 12 } else { 9 };
        if !self.control(slot, [0xa0, 6, 0, kind, 0, 0, len, 0], Some(&buf)) {
            return;
        }
        let d = buf.slice();
        if d[0] < 7 || d[1] != kind || d[2] == 0 || d[2] > 31 {
            println!("hub slot {slot}: unsupported descriptor");
            return;
        }
        let ports = d[2];
        let power_switching = d[3] & 3;
        let power_delay = (d[5] as u64 * 2).max(100);
        let think_time = if speed == 3 {
            (d[3] as u32 >> 5) & 3
        } else {
            0
        };
        if ss && !self.control(slot, [0x20, 12, path.depth, 0, 0, 0, 0, 0], None) {
            return;
        }
        let input = self.input_context();
        self.ctx_w(&input, 0, 1, 1); // Slot context only; retain EP0.
        self.ctx_w(&input, 1, 0, path.slot0(speed, 1) | 1 << 26);
        self.ctx_w(&input, 1, 1, path.slot1() | (ports as u32) << 24);
        self.ctx_w(&input, 1, 2, path.slot2() | think_time << 16);
        let command = if self.m.read32(0) >> 16 > 0x95 {
            TRB_CONFIGURE_EP
        } else {
            TRB_EVALUATE
        };
        if self.command([
            input.iova as u32,
            (input.iova >> 32) as u32,
            0,
            command << 10 | (slot as u32) << 24,
        ]).is_none() {
            return;
        }
        let Some((endpoint, mps, interval)) = status_endpoint else {
            println!("hub slot {slot}: no status change endpoint; its ports won't report plugging");
            self.hub_scan(slot, path, speed, ports, power_delay, &buf);
            return;
        };
        // Before any child attaches, as in Linux hub_configure: changing a hub's contexts under running
        // children isn't something to ask of a controller. A separate command, because the slot context may
        // have gone through Evaluate Context.
        let dci = endpoint * 2 + 1;
        let ring = Ring::new(&mut self.space);
        let c = dci as usize + 1;
        self.ctx_w(&input, c, 0, interval_exponent(speed, interval) << 16);
        self.ctx_w(&input, c, 1, 3 << 1 | 7 << 3 | (mps as u32) << 16);
        self.ctx_w(&input, c, 2, ring.buf.iova as u32 | 1);
        self.ctx_w(&input, c, 3, (ring.buf.iova >> 32) as u32);
        self.ctx_w(&input, c, 4, (mps as u32) << 16 | mps as u32);
        self.ctx_w(&input, 0, 1, 1 | 1 << dci);
        self.ctx_w(&input, 1, 0, path.slot0(speed, dci) | 1 << 26);
        if self.command([input.iova as u32, (input.iova >> 32) as u32, 0, TRB_CONFIGURE_EP << 10 | (slot as u32) << 24]).is_none() {
            return;
        }
        let Ok(report) = self.space.alloc(4096) else {return;};
        let mut pipe = Pipe { slot, dci, ports, length: (mps as u32).clamp(1, 8), ring, report, scratch: buf.view(), errors: 0, power_switching };
        pipe.queue();
        self.hub_pipes.push(pipe);
        self.doorbell(slot, dci);
        self.hub_scan(slot, path, speed, ports, power_delay, &buf);
    }

    /// Powers the ports and attaches what's already there.
    fn hub_scan(&mut self, slot: u8, path: Path, speed: u32, ports: u8, power_delay: u64, buf: &DmaBuffer) {
        let ss = speed >= 4;
        for port in 1..=ports {
            self.hub_port_feature(slot, port, 8, true);
        }
        self.delay_ms(power_delay);
        for port in 1..=ports {
            let Some((status, changes)) = self.hub_port_status(slot, port, buf) else {
                continue;
            };
            self.hub_clear_changes(slot, port, ss, changes);
            if status & 1 != 0 {
                self.hub_attach(slot, path, speed, port, buf);
            }
        }
    }

    fn hub_clear_changes(&mut self, slot: u8, port: u8, ss: bool, changes: u16) {
        for (bit, feature) in [(0, 16), (1, 17), (2, 18), (3, 19), (4, 20)] {
            if changes & (1 << bit) != 0 {
                self.hub_port_feature(slot, port, feature, false);
            }
        }
        if ss {
            for (bit, feature) in [(5, 29), (6, 25), (7, 26)] {
                if changes & (1 << bit) != 0 {
                    self.hub_port_feature(slot, port, feature, false);
                }
            }
        }
    }

    /// Resets a connected port and sets up the device there.
    fn hub_attach(&mut self, slot: u8, path: Path, speed: u32, port: u8, buf: &DmaBuffer) {
        for attempt in 0..super::ATTACH_TRIES {
            if self.hub_attach_once(slot, path, speed, port, buf) {return;}
            match self.hub_port_status(slot, port, buf) {
                Some((status, _)) if status & 1 != 0 => {}
                _ => return,
            }
            println!("hub slot {slot} port {port}: device didn't answer, attempt {}", attempt + 1);
            self.delay_ms(super::ATTACH_RETRY_MS);
        }
    }

    /// True unless the device failed to answer after a reset.
    fn hub_attach_once(&mut self, slot: u8, path: Path, speed: u32, port: u8, buf: &DmaBuffer) -> bool {
        let ss = speed >= 4;
        if !self.hub_port_feature(slot, port, 4, true) {
            return true;
        }
        let end = sys::after_ms(1000);
        let mut ready = None;
        while sys::clock() < end {
            self.delay_ms(10);
            let Some((status, changes)) = self.hub_port_status(slot, port, buf) else {
                break;
            };
            if status & 1 == 0 || status & 8 != 0 {
                break;
            }
            if status & 0x10 == 0 && status & 2 != 0 {
                ready = Some((status, changes));
                break;
            }
        }
        let Some((status, changes)) = ready else {
            println!("hub slot {slot} port {port}: reset did not enable device");
            return false;
        };
        self.hub_clear_changes(slot, port, ss, changes);
        self.delay_ms(10); // Reset recovery before the first control transfer.
        let child_speed = if ss {
            4
        } else if status & 0x400 != 0 {
            3
        } else if status & 0x200 != 0 {
            2
        } else {
            1
        };
        let Some(child) = path.child(slot, speed, port, child_speed) else {
            println!("hub slot {slot} port {port}: maximum USB depth reached");
            return true;
        };
        self.enumerate_device(child, child_speed, Some((slot, port)))
    }

    /// The hub's status change endpoint finished a TD.
    pub(crate) fn hub_event(&mut self, slot: u8, dci: u8, ev: &[u32; 4]) {
        let Some(pipe) = self.hub_pipes.iter_mut().find(|p| p.owns(slot, dci)) else {return;};
        if matches!(code(ev), 1 | 13) {
            pipe.errors = 0;
            let length = (pipe.length as usize).saturating_sub((ev[2] & 0xff_ffff) as usize);
            let bitmap = pipe.report.slice()[..length].to_vec();
            let ports = pipe.ports;
            let scratch = pipe.scratch.view();
            if bitmap.first().is_some_and(|b| b & 1 != 0) {self.hub_status_change(slot, &scratch);}
            for port in changed_ports(&bitmap, ports) {
                self.hub_port_change(slot, port, &scratch);
            }
        } else {
            // The hub may be leaving, whose removal comes from its parent. If it's still here, go on watching it.
            pipe.errors += 1;
            let errors = pipe.errors;
            println!("hub slot {slot}: status endpoint ended with code {}", code(ev));
            if errors > 3 || !self.hub_pipe_recover(slot, dci) {
                println!("hub slot {slot}: not watching its ports");
                return;
            }
        }
        let Some(pipe) = self.hub_pipes.iter_mut().find(|p| p.owns(slot, dci)) else {return;};
        pipe.queue();
        self.doorbell(slot, dci);
    }

    fn hub_pipe_recover(&mut self, slot: u8, dci: u8) -> bool {
        let reset = TRB_RESET_EP << 10 | (dci as u32) << 16 | (slot as u32) << 24;
        if self.try_command([0, 0, 0, reset], 500).is_none_or(|e| code(&e) != 1) {return false;}
        let Some(pipe) = self.hub_pipes.iter().find(|p| p.owns(slot, dci)) else {return false;};
        let producer = pipe.ring.buf.iova + pipe.ring.idx as u64 * 16 | pipe.ring.cycle as u64;
        let dequeue = TRB_SET_DEQUEUE << 10 | (dci as u32) << 16 | (slot as u32) << 24;
        self.try_command([producer as u32, (producer >> 32) as u32, 0, dequeue], 500).is_some_and(|e| code(&e) == 1)
    }

    /// A hub-wide local power or over-current change: acknowledged, or the hub reports it forever.
    fn hub_status_change(&mut self, slot: u8, buf: &DmaBuffer) {
        if !self.control(slot, [0xa0, 0, 0, 0, 0, 0, 4, 0], Some(buf)) {return;}
        let changes = u16::from_le_bytes([buf.slice()[2], buf.slice()[3]]);
        for (bit, feature) in [(0, 0), (1, 1)] {
            if changes & (1 << bit) != 0 {
                self.control(slot, [0x20, 1, feature, 0, 0, 0, 0, 0], None);
            }
        }
    }

    /// A hub port changed: the device there left, a new one came, or both.
    pub(crate) fn hub_port_change(&mut self, slot: u8, port: u8, buf: &DmaBuffer) {
        let Some(device) = self.devices.get(slot as usize).and_then(|d| *d) else {return;};
        let Some((status, changes)) = self.hub_port_status(slot, port, buf) else {return;};
        self.hub_clear_changes(slot, port, device.speed >= 4, changes);
        let child = (1..self.devices.len()).find(|&c| self.devices[c].is_some_and(|d| d.parent == Some((slot, port))));
        let plan = port_plan(child.is_some(), status & 1 != 0, changes & 1 != 0);
        if plan.remove {self.remove_device(child.unwrap() as u8);}
        if plan.attach {
            self.attach_started();
            self.settle();
            match self.hub_port_status(slot, port, buf) {
                Some((status, _)) if status & 1 != 0 => self.hub_attach(slot, device.path, device.speed, port, buf),
                _ => {}
            }
            self.attach_finished();
        }
    }
}
