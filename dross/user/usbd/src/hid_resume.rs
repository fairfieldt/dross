//! Complete reset-resume of a retained, wholly owned USB2 boot-HID leaf.
//! Linux hub.c usb_reset_and_verify_device and usbhid hid_post_reset are
//! references; this does not reset hubs, storage, network or mixed functions.
use super::{
    DmaBuffer, Hid, TRB_ADDRESS_DEVICE, TRB_CONFIGURE_EP, TRB_RESET_DEVICE, Xhci, code, println,
    queue, sys,
};
use alloc::vec::Vec;
use dross_rt::Error;
use crate::hid_pm::{self, Config, Stage};

struct Endpoint {
    index: usize,
    context: [u32; 5],
}
pub(crate) struct Leaf {
    config: Config,
    descriptor: Vec<u8>,
    reports: Vec<(u8, Vec<u8>)>,
    class: Vec<[u8; 8]>,
    endpoints: Vec<Endpoint>,
    /// Kept even if a command timeout leaves xHC ownership uncertain.
    input: DmaBuffer,
    refill: bool,
}

struct Reset<'a> {
    x: &'a mut Xhci,
    leaf: &'a mut Leaf,
    slot: u8,
    device: super::hub::Device,
    buffer: &'a DmaBuffer,
    end: u64,
    error: Option<Error>,
}
impl Reset<'_> {
    fn control(&mut self, slot: u8, setup: [u8; 8], data: bool) -> Result<(), Error> {
        self.x.control_bounded(
            slot,
            setup,
            data.then_some(self.buffer),
            self.end.min(sys::after_ms(500)),
        )
    }
    fn command(&mut self, trb: [u32; 4]) -> Result<(), Error> {
        match self.x.command_until(trb, self.end.min(sys::after_ms(500))) {
            Some(e) if code(&e) == 1 => Ok(()),
            Some(_) => Err(Error::Busy),
            None => Err(Error::TimedOut),
        }
    }
    fn delay(&self, ms: u64) -> Result<(), Error> {
        let until = sys::after_ms(ms);
        if until > self.end {
            return Err(Error::TimedOut);
        }
        while sys::clock() < until {
            let _ = self.x.irq.wait(until);
        }
        Ok(())
    }
    fn port_status(&mut self) -> Result<(u16, u16), Error> {
        let (hub, port) = self.device.parent.ok_or(Error::InvalidArgs)?;
        self.control(hub, [0xa3, 0, 0, 0, port, 0, 4, 0], true)?;
        let b = self.buffer.slice();
        Ok((
            u16::from_le_bytes([b[0], b[1]]),
            u16::from_le_bytes([b[2], b[3]]),
        ))
    }
    fn context(&self) -> &DmaBuffer {
        self.x.contexts[self.slot as usize].as_ref().unwrap()
    }
    fn slot_state(&self) -> u32 {
        self.context().read32(12) >> 27 & 31
    }
    fn quiescent(&self) -> Result<(), Error> {
        if self.device.hub
            || self.device.parent.is_none()
            || self.slot_state() != 3
            || self.x.ep0_context(self.slot).0 != 3
            || self.leaf.refill
        {
            return Err(Error::Busy);
        }
        let (hub, _) = self.device.parent.unwrap();
        if self
            .x
            .devices
            .get(hub as usize)
            .and_then(|d| *d)
            .is_none_or(|d| !d.hub || d.speed >= 4)
            || self
                .x
                .devices
                .iter()
                .flatten()
                .any(|d| d.parent.is_some_and(|(p, _)| p == self.slot))
            || self
                .x
                .network
                .as_ref()
                .is_some_and(|n| (2..=31).any(|dci| n.owns_endpoint(self.slot as usize, dci)))
            || self.x.contexts.iter().enumerate().any(|(slot, c)| {
                slot != self.slot as usize
                    && c.as_ref().is_some_and(|c| c.read32(12) >> 27 & 31 == 1)
            })
        {
            return Err(Error::Busy);
        }
        for dci in 2..=31 {
            let owned = self
                .leaf
                .endpoints
                .iter()
                .any(|e| self.x.endpoints[e.index].dci as usize == dci);
            if self.context().read32(dci * self.x.ctx_size) & 7 != if owned { 3 } else { 0 } {
                return Err(Error::Busy);
            }
        }
        Ok(())
    }
    fn reset_port(&mut self) -> Result<(), Error> {
        let (hub, port) = self.device.parent.unwrap();
        let (status, changes) = self.port_status()?;
        // The normal port-resume proof has completed. No disconnect, reset,
        // overcurrent or still-suspended port is licensed for reset-resume.
        if status & (0x100 | 3 | 4 | 8 | 0x10) != 0x103 || changes & 1 != 0 {
            println!(
                "USB HID reset slot{}: refusing initial port status{status:#06x} changes{changes:#06x}",
                self.slot
            );
            return Err(Error::Busy);
        }
        self.control(hub, [0x23, 3, 4, 0, port, 0, 0, 0], false)?;
        // Linux hub_port_init selects HUB_LONG_RESET_TIME for low speed.
        // This is reset timing, separate from the unchanged 40+10ms resume.
        let first = if self.device.speed == 2 { 200 } else { 10 };
        self.delay(first)?;
        let mut elapsed = first;
        loop {
            let (status, changes) = self.port_status()?;
            if status & 0x10 == 0 && status & 1 != 0 {
                let speed = if status & 0x400 != 0 {
                    3
                } else if status & 0x200 != 0 {
                    2
                } else {
                    1
                };
                if status & (0x100 | 3 | 4 | 8) != 0x103
                    || changes & 1 != 0
                    || speed != self.device.speed
                    || changes & 0x10 == 0
                {
                    println!(
                        "USB HID reset slot{}: refusing reset port status{status:#06x} changes{changes:#06x} speed{speed}, retained{}",
                        self.slot, self.device.speed
                    );
                    return Err(Error::Busy);
                }
                self.control(hub, [0x23, 1, 20, 0, port, 0, 0, 0], false)?;
                // Linux hub_port_reset uses TRSTRCY10ms plus40ms recovery.
                self.delay(50)?;
                println!(
                    "USB HID reset slot{}: leaf hub{hub}/port{port} reset, speed{speed} status{status:#06x}",
                    self.slot
                );
                return Ok(());
            }
            if elapsed >= 800 {
                return Err(Error::TimedOut);
            }
            self.delay(200)?;
            elapsed += 200;
        }
    }
    fn reset_slot(&mut self) -> Result<(), Error> {
        self.command([0, 0, 0, TRB_RESET_DEVICE << 10 | (self.slot as u32) << 24])?;
        if self.slot_state() != 1
            || self.context().read32(12) & 0xff != 0
            || self.context().read32(0) >> 27 & 31 != 1
            || self.x.ep0_context(self.slot).0 != 1
            || (2..=31).any(|dci| self.context().read32(dci * self.x.ctx_size) & 7 != 0)
        {
            return Err(Error::Busy);
        }
        // xHCI4.6.11 disables these endpoints and aborts not-yet-posted events.
        // Consume already-posted leaf events before reusing the old ring memory.
        let slot = self.slot;
        self.x
            .pending
            .retain(|e| !(super::trb_type(e) == super::EV_TRANSFER && (e[3] >> 24) as u8 == slot));
        while let Some(e) = self.x.poll_event() {
            if sys::clock() >= self.end {
                return Err(Error::TimedOut);
            }
            if !(super::trb_type(&e) == super::EV_TRANSFER && (e[3] >> 24) as u8 == slot) {
                self.x.pending.push_back(e);
            }
        }
        for e in &self.leaf.endpoints {
            self.x.endpoints[e.index].ring.clear();
        }
        println!(
            "USB HID reset slot{slot}: Default/address0, EP0 Running, old HID endpoints Disabled; rings retained"
        );
        Ok(())
    }
    fn clear_input(&self) {
        for at in (0..4096).step_by(4) {
            self.leaf.input.write32(at, 0);
        }
    }
    fn address(&mut self) -> Result<(), Error> {
        self.clear_input();
        let path = self.device.path;
        let input = &self.leaf.input;
        let ring = self.x.ep0[self.slot as usize]
            .as_ref()
            .ok_or(Error::NotFound)?;
        let producer = ring.buf.iova + ring.idx as u64 * 16 | ring.cycle as u64;
        let mps = self.device.descriptor[7] as u32;
        self.x.ctx_w(input, 0, 1, 3);
        self.x.ctx_w(input, 1, 0, path.slot0(self.device.speed, 1));
        self.x.ctx_w(input, 1, 1, path.slot1());
        self.x.ctx_w(input, 1, 2, path.slot2());
        self.x.ctx_w(input, 2, 1, 3 << 1 | 4 << 3 | mps << 16);
        self.x.ctx_w(input, 2, 2, producer as u32);
        self.x.ctx_w(input, 2, 3, (producer >> 32) as u32);
        self.x.ctx_w(input, 2, 4, 8);
        let iova = input.iova;
        self.command([
            iova as u32,
            (iova >> 32) as u32,
            0,
            TRB_ADDRESS_DEVICE << 10 | (self.slot as u32) << 24,
        ])?;
        if self.slot_state() != 2
            || self.context().read32(12) & 0xff == 0
            || self.x.ep0_context(self.slot).0 != 1
        {
            return Err(Error::Busy);
        }
        // Linux hub_port_init allows SET_ADDRESS to settle before descriptors.
        self.delay(10)
    }
    fn identity(&mut self) -> Result<(), Error> {
        self.control(self.slot, [0x80, 6, 0, 1, 0, 0, 8, 0], true)?;
        if self.buffer.slice()[..8] != self.device.descriptor[..8] {
            return Err(Error::Busy);
        }
        self.control(self.slot, [0x80, 6, 0, 1, 0, 0, 18, 0], true)?;
        if self.buffer.slice()[..18] != self.device.descriptor {
            return Err(Error::Busy);
        }
        let length = self.leaf.descriptor.len() as u16;
        let [lo, hi] = length.to_le_bytes();
        self.control(self.slot, [0x80, 6, 0, 2, 0, 0, 9, 0], true)?;
        if self.buffer.slice()[..9] != self.leaf.descriptor[..9] {
            return Err(Error::Busy);
        }
        self.control(self.slot, [0x80, 6, 0, 2, 0, 0, lo, hi], true)?;
        if self.buffer.slice()[..length as usize] != self.leaf.descriptor {
            return Err(Error::Busy);
        }
        Ok(())
    }
    fn configuration(&mut self) -> Result<(), Error> {
        self.control(
            self.slot,
            [0, 9, self.leaf.config.value, 0, 0, 0, 0, 0],
            false,
        )?;
        self.control(self.slot, [0x80, 8, 0, 0, 0, 0, 1, 0], true)?;
        if self.buffer.slice()[0] != self.leaf.config.value {
            return Err(Error::Busy);
        }
        Ok(())
    }
    fn reports(&mut self) -> Result<(), Error> {
        for index in 0..self.leaf.reports.len() {
            let (iface, report) = &self.leaf.reports[index];
            let [lo, hi] = (report.len() as u16).to_le_bytes();
            let iface = *iface;
            self.control(self.slot, [0x81, 6, 0, 0x22, iface, 0, lo, hi], true)?;
            if self.buffer.slice()[..self.leaf.reports[index].1.len()] != self.leaf.reports[index].1
            {
                return Err(Error::Busy);
            }
        }
        Ok(())
    }
    fn class_state(&mut self) -> Result<(), Error> {
        for index in 0..self.leaf.class.len() {
            self.control(self.slot, self.leaf.class[index], false)?;
        }
        Ok(())
    }
    fn endpoints(&mut self) -> Result<(), Error> {
        self.clear_input();
        let input = &self.leaf.input;
        let mut add = 1;
        let mut max = 1;
        for endpoint in &self.leaf.endpoints {
            let e = &self.x.endpoints[endpoint.index];
            let dci = e.dci;
            add |= 1 << dci;
            max = max.max(dci);
            for (dw, value) in endpoint.context.into_iter().enumerate() {
                self.x.ctx_w(input, dci as usize + 1, dw, value);
            }
            self.x
                .ctx_w(input, dci as usize + 1, 2, e.ring.buf.iova as u32 | 1);
            self.x
                .ctx_w(input, dci as usize + 1, 3, (e.ring.buf.iova >> 32) as u32);
        }
        self.x.ctx_w(input, 0, 1, add);
        self.x
            .ctx_w(input, 1, 0, self.device.path.slot0(self.device.speed, max));
        self.x.ctx_w(input, 1, 1, self.device.path.slot1());
        self.x.ctx_w(input, 1, 2, self.device.path.slot2());
        let iova = input.iova;
        self.command([
            iova as u32,
            (iova >> 32) as u32,
            0,
            TRB_CONFIGURE_EP << 10 | (self.slot as u32) << 24,
        ])?;
        if self.slot_state() != 3 {
            return Err(Error::Busy);
        }
        for endpoint in &self.leaf.endpoints {
            let e = &self.x.endpoints[endpoint.index];
            let at = e.dci as usize * self.x.ctx_size;
            let deq = self.context().read32(at + 8) as u64
                | (self.context().read32(at + 12) as u64) << 32;
            if self.context().read32(at) & 7 != 1 || deq & !15 != e.ring.buf.iova {
                return Err(Error::Busy);
            }
        }
        Ok(())
    }
    fn status(&mut self) -> Result<(), Error> {
        self.control(self.slot, [0x80, 0, 0, 0, 0, 0, 2, 0], true)?;
        let status = u16::from_le_bytes([self.buffer.slice()[0], self.buffer.slice()[1]]);
        if status & !3 != 0 {
            return Err(Error::Busy);
        }
        println!(
            "USB HID reset slot{}: original device/config/reports/class restored, mandatory status{status:#06x}",
            self.slot
        );
        Ok(())
    }
    fn release(&mut self) -> Result<(), Error> {
        let keyboard = self.leaf.config.interfaces.iter().any(|i| i.keyboard);
        let mouse = self.leaf.config.interfaces.iter().any(|i| !i.keyboard);
        if let Some(seat) = &mut self.x.seat {
            seat.release_reset_hid(keyboard, mouse, self.end)?;
        }
        for endpoint in &self.leaf.endpoints {
            self.x.endpoints[endpoint.index].last = [0; 8];
        }
        self.leaf.refill = true;
        Ok(())
    }
}
impl hid_pm::Host for Reset<'_> {
    fn step(&mut self, stage: Stage) -> bool {
        let result = if sys::clock() >= self.end {
            Err(Error::TimedOut)
        } else {
            match stage {
                Stage::Quiescent => self.quiescent(),
                Stage::PortReset => self.reset_port(),
                Stage::SlotReset => self.reset_slot(),
                Stage::Address => self.address(),
                Stage::Identity => self.identity(),
                Stage::Configuration => self.configuration(),
                Stage::Reports => self.reports(),
                Stage::ClassState => self.class_state(),
                Stage::Endpoints => self.endpoints(),
                Stage::Status => self.status(),
                Stage::Release => self.release(),
            }
        };
        if let Err(error) = result {
            self.error = Some(error);
            println!(
                "USB HID reset slot{}: failed {stage:?}: {error:?}; retained, no refill",
                self.slot
            );
            let context = self.context();
            println!(
                "USB HID reset slot{}: output slot{:08x?} EP0{:x?}",
                self.slot,
                core::array::from_fn::<_, 4, _>(|i| context.read32(i * 4)),
                self.x.ep0_context(self.slot)
            );
            for endpoint in &self.leaf.endpoints {
                let e = &self.x.endpoints[endpoint.index];
                let at = e.dci as usize * self.x.ctx_size;
                println!(
                    "USB HID reset slot{} endpoint{}: output{:08x?}",
                    self.slot,
                    e.dci,
                    core::array::from_fn::<_, 5, _>(|i| context.read32(at + i * 4))
                );
            }
            false
        } else {
            true
        }
    }
}

impl Leaf {
    /// Entries at these indices (ascending) left `Xhci::endpoints`; none of them were this leaf's.
    pub(crate) fn endpoints_removed(&mut self, removed: &[usize]) {
        for e in &mut self.endpoints {
            e.index -= removed.iter().filter(|&&r| r < e.index).count();
        }
    }
}

impl Xhci {
    pub(crate) fn retain_hid_leaf(
        &mut self,
        slot: u8,
        config: Config,
        descriptor: Vec<u8>,
        reports: Vec<(u8, Vec<u8>)>,
        class: Vec<[u8; 8]>,
        first: usize,
        input: &DmaBuffer,
    ) {
        if config.interfaces.len() != self.endpoints.len() - first
            || reports.len() != config.interfaces.len()
        {
            return;
        }
        let mut endpoints = Vec::new();
        for iface in &config.interfaces {
            let Some(index) = (first..self.endpoints.len()).find(|i| {
                let e = &self.endpoints[*i];
                e.slot == slot
                    && e.dci == iface.endpoint * 2 + 1
                    && matches!(e.kind, Hid::Keyboard | Hid::Mouse)
                    && e.len == iface.max_packet as u32
            }) else {
                return;
            };
            if !class.iter().any(|s| s[1] == 0x0b && s[4] == iface.number) {
                return;
            }
            let dci = self.endpoints[index].dci as usize;
            let context =
                core::array::from_fn(|dw| input.read32((dci + 1) * self.ctx_size + dw * 4));
            endpoints.push(Endpoint { index, context });
        }
        let Ok(input) = self.space.alloc(4096) else {
            return;
        };
        println!(
            "USB HID leaf slot{slot}: complete reset-resume snapshot, {} interfaces/reports, {} class requests",
            config.interfaces.len(),
            class.len()
        );
        self.hid_leaves[slot as usize] = Some(Leaf {
            config,
            descriptor,
            reports,
            class,
            endpoints,
            input,
            refill: false,
        });
    }
    pub(crate) fn reset_hid_leaf(
        &mut self,
        slot: u8,
        buffer: &DmaBuffer,
        end: u64,
    ) -> Result<(), Error> {
        let device = self
            .devices
            .get(slot as usize)
            .and_then(|d| *d)
            .ok_or(Error::NotFound)?;
        let Some(mut leaf) = self
            .hid_leaves
            .get_mut(slot as usize)
            .and_then(Option::take)
        else {
            return Err(Error::InvalidArgs);
        };
        let mut reset = Reset {
            x: self,
            leaf: &mut leaf,
            slot,
            device,
            buffer,
            end,
            error: None,
        };
        let result =
            hid_pm::reset_and_verify(&mut reset).map_err(|_| reset.error.unwrap_or(Error::Busy));
        self.hid_leaves[slot as usize] = Some(leaf);
        result
    }
    pub(crate) fn refill_reset_hid(&mut self) {
        for leaf in self.hid_leaves.iter_mut().flatten().filter(|l| l.refill) {
            for endpoint in &leaf.endpoints {
                let e = &mut self.endpoints[endpoint.index];
                queue(e);
                self.m.write32(self.db + e.slot as usize * 4, e.dci as u32);
                println!(
                    "USB HID reset slot{} endpoint{}: fresh input TD after complete tree proof",
                    e.slot, e.dci
                );
            }
            leaf.refill = false;
        }
    }
}
