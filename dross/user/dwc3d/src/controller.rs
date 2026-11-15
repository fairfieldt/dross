//! The DWC_usb3 core in device mode: taking it over, the event buffer and endpoint commands. The order of operations follows
//! Linux's `dwc3_core_init` and `__dwc3_gadget_start`, read for the hardware's behaviour. Quirks that matter only to SuperSpeed or
//! to chips other than SDM845 are left out.
use crate::layout;
use crate::regs::*;
use crate::{Bus, Error};
use dma_memory::DmaMemory;

pub const EP0_OUT: u8 = 0;
pub const EP0_IN: u8 = 1;
pub const BULK_OUT: u8 = 2;
pub const BULK_IN: u8 = 3;
pub const NOTIFY_IN: u8 = 5;

/// Linux bounds a soft reset at about 1 ms of polling.
const SOFT_RESET_US: u64 = 10_000;
/// Linux gives Run/Stop 2 s to take effect.
const RUN_STOP_US: u64 = 2_000_000;
/// Linux's 5000 register reads; an endpoint command normally takes tens of microseconds.
const COMMAND_US: u64 = 5_000;
/// A forced End Transfer has no completion to poll without an event. Linux waits this long before touching the TRBs again.
const END_TRANSFER_US: u32 = 1_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    Endpoint { ep: u8, kind: u8, status: u8 },
    Device { kind: u8, info: u32 },
    Other(u32),
}

impl Event {
    pub fn decode(word: u32) -> Event {
        if word & EVENT_DEVICE == 0 {
            Event::Endpoint { ep: (word >> 1 & 0x1f) as u8, kind: (word >> 6 & 0xf) as u8, status: (word >> 12 & 0xf) as u8 }
        } else if word >> 1 & 0x7f == 0 {
            Event::Device { kind: (word >> 8 & 0xf) as u8, info: word >> 16 & 0x1ff }
        } else {
            Event::Other(word)
        }
    }
}

/// Clears Run/Stop and waits for the core to halt, acknowledging events unread because a core won't halt with any pending.
/// False if it never halted. For a core a previous run of the driver left running, before this run has a controller.
pub fn halt<B: Bus>(bus: &mut B) -> bool {
    bus.update(DCTL, DCTL_RUN_STOP | DCTL_ULSTCHNGREQ_MASK, 0);
    let start = bus.now_us();
    loop {
        let count = bus.read(GEVNTCOUNT) & GEVNTCOUNT_MASK;
        if count != 0 {
            bus.write(GEVNTCOUNT, count);
        }
        if bus.read(DSTS) & DSTS_DEVCTRLHLT != 0 {
            return true;
        }
        if bus.now_us().saturating_sub(start) >= RUN_STOP_US {
            return false;
        }
    }
}

/// Halts the core, turns its device events off and, once halted, points its event buffer away (GEVNTADR zero, GEVNTSIZ
/// masked and empty), so it has nowhere to write. False if it never halted. For a core a previous run of the driver left
/// as it was, before this run asks for the SMMU bank: the kernel passes the bank on only with the core halted, and then
/// clears the old run's mappings, which a core still writing events would fault on.
pub fn stop_core<B: Bus>(bus: &mut B) -> bool {
    let halted = halt(bus);
    bus.write(DEVTEN, 0);
    if halted {
        bus.write(GEVNTADRLO, 0);
        bus.write(GEVNTADRHI, 0);
        bus.write(GEVNTSIZ, GEVNTSIZ_INTMASK);
        let stale = bus.read(GEVNTCOUNT);
        bus.write(GEVNTCOUNT, stale);
    }
    halted
}

pub struct Controller<B: Bus> {
    bus: B,
    position: usize,
    /// Physical endpoints holding a transfer resource, which DEPSTARTCFG takes back.
    allocated: u32,
}

impl<B: Bus> Controller<B> {
    /// Finds the core and stops it if something left it running, then gets the PHY interface ready for PHY init. The caller
    /// must know the block is clocked: a read here with the clocks off can hang the bus.
    pub fn attach(mut bus: B) -> Result<Controller<B>, Error> {
        let id = bus.read(GSNPSID);
        if !matches!(id >> 16, IP_DWC3 | IP_DWC31) {
            return Err(Error::Identity(id));
        }
        // The engine needs bulk 1 in and out and an interrupt 2 in, as well as EP0.
        let params = bus.read(GHWPARAMS3);
        if params >> 12 & 0x3f < 6 || params >> 18 & 0x1f < 3 {
            return Err(Error::Identity(params));
        }
        let mut controller = Controller { bus, position: 0, allocated: 0 };
        controller.halt();
        controller.bus.write(DEVTEN, 0);
        // SDM845's device tree carries snps,dis_u2_susphy_quirk and snps,dis_enblslpm_quirk, so both stay clear, and Linux's
        // dance around each endpoint command to clear them isn't needed. SUSPHY must be clear before PHY init.
        controller.bus.update(GUSB2PHYCFG, GUSB2PHYCFG_SUSPHY | GUSB2PHYCFG_ENBLSLPM, 0);
        // The core has a USB 3 port even though this phone doesn't wire it, and Linux treats it the same way.
        controller.bus.update(GUSB3PIPECTL, GUSB3PIPECTL_SUSPHY | GUSB3PIPECTL_UX_EXIT_PX, 0);
        Ok(controller)
    }

    /// Soft-resets the core and programs everything up to the point of enabling EP0. Works on a stopped or a fresh controller.
    pub fn initialize(&mut self, events_at: u64) -> Result<(), Error> {
        // Device mode first, so the reset is the one Linux does last, when it connects.
        self.bus.update(GCTL, GCTL_PRTCAP_MASK, GCTL_PRTCAP_DEVICE);
        self.soft_reset()?;
        self.bus.update(GCTL, GCTL_SCALEDOWN_MASK | GCTL_DISSCRAMBLE | GCTL_DSBLCLKGTNG, 0);
        // A controller left running may have endpoints enabled that nothing here knows of.
        self.bus.write(DALEPENA, 0);
        let revision = self.bus.read(GSNPSID);
        if revision >> 16 == IP_DWC3 && revision >= REVISION_290A {
            self.bus.update(GUCTL1, 0, GUCTL1_DEV_FORCE_20_CLK_FOR_30_CLK);
        }
        // Makes CMDACT stay up until an End Transfer with a completion is really done, which EP0 waits on.
        if revision >> 16 == IP_DWC3 && revision >= REVISION_310A {
            self.bus.update(GUCTL2, 0, GUCTL2_RST_ACTBITLATER);
        }
        self.bus.write(GEVNTADRLO, events_at as u32);
        self.bus.write(GEVNTADRHI, (events_at >> 32) as u32);
        self.bus.write(GEVNTSIZ, layout::EVENT_BYTES as u32);
        let stale = self.bus.read(GEVNTCOUNT);
        self.bus.write(GEVNTCOUNT, stale);
        self.position = 0;
        if revision >> 16 != IP_DWC3 || revision >= REVISION_300A {
            self.bus.write(DEV_IMOD, 0);
        }
        // No LPM: the descriptors claim USB 2.0 without a BOS, so a host won't ask for it. NumP only matters to SuperSpeed.
        self.bus.update(DCFG, DCFG_SPEED_MASK | DCFG_LPM_CAP, DCFG_HIGHSPEED);
        self.start_config(0)?;
        for ep in [EP0_OUT, EP0_IN] {
            self.configure_ep0(ep, 512, DEPCFG_ACTION_INIT)?;
            self.allocate_resource(ep)?;
            self.enable(ep);
        }
        Ok(())
    }

    pub fn enable_events(&mut self) {
        self.bus.update(GUSB3PIPECTL, 0, GUSB3PIPECTL_SUSPHY);
        self.bus.write(
            DEVTEN,
            DEVTEN_EVNTOVERFLOW
                | DEVTEN_CMDCMPLT
                | DEVTEN_ERRTICERR
                | DEVTEN_WKUP
                | DEVTEN_CONNECTDONE
                | DEVTEN_USBRST
                | DEVTEN_DISCONN
                | DEVTEN_U3L2L1SUSP,
        );
    }

    /// Lets the host see the device.
    pub fn run(&mut self) -> Result<(), Error> {
        self.write_dctl(DCTL_KEEP_CONNECT, DCTL_RUN_STOP);
        if self.bus.poll(DSTS, RUN_STOP_US, |value| value & DSTS_DEVCTRLHLT == 0) { Ok(()) } else { Err(Error::Run) }
    }

    /// Clears Run/Stop and waits for the core to halt, acknowledging events unread because a core won't halt with any pending.
    /// False if it never halted, which a soft reset may still mend.
    pub fn halt(&mut self) -> bool {
        halt(&mut self.bus)
    }

    /// Stops the core using the event buffer, so the memory behind it can be given back. False if it wouldn't stop.
    pub fn shut_down(&mut self) -> bool {
        stop_core(&mut self.bus)
    }

    fn write_dctl(&mut self, clear: u32, set: u32) {
        self.bus.update(DCTL, clear | DCTL_ULSTCHNGREQ_MASK, set);
    }

    fn soft_reset(&mut self) -> Result<(), Error> {
        self.write_dctl(DCTL_RUN_STOP, DCTL_CSFTRST);
        self.allocated = 0;
        if self.bus.poll(DCTL, SOFT_RESET_US, |value| value & DCTL_CSFTRST == 0) { Ok(()) } else { Err(Error::SoftReset) }
    }

    /// Reads up to `out.len()` events and acknowledges them.
    pub fn read_events<D: DmaMemory>(&mut self, dma: &D, out: &mut [u32]) -> Result<usize, Error> {
        let raw = self.bus.read(GEVNTCOUNT);
        let count = raw & GEVNTCOUNT_MASK;
        if count == 0 {
            return Ok(0);
        }
        if count as usize > layout::EVENT_BYTES {
            return Err(Error::EventCount(raw));
        }
        let events = (count as usize / 4).min(out.len());
        for (index, word) in out[..events].iter_mut().enumerate() {
            // A barrier before the first read: the count was read from the device before the events were.
            if index == 0 {
                dma.invalidate(layout::EVENTS + self.position, 4);
            }
            let mut bytes = [0; 4];
            dma.read(layout::EVENTS + self.position, &mut bytes);
            *word = u32::from_le_bytes(bytes);
            self.position = (self.position + 4) % layout::EVENT_BYTES;
        }
        self.bus.write(GEVNTCOUNT, events as u32 * 4);
        Ok(events)
    }

    pub fn start_config(&mut self, resource_index: u32) -> Result<(), Error> {
        self.command(EP0_OUT, DEPCMD_DEPSTARTCFG | resource_index << DEPCMD_PARAM_SHIFT, [0; 3])?;
        self.allocated = if resource_index == 0 { 0 } else { self.allocated & 3 };
        Ok(())
    }

    /// EP0 starts at SuperSpeed's packet size, as Linux, and connect-done corrects it for the speed the host chose.
    pub fn configure_ep0(&mut self, ep: u8, packet: u32, action: u32) -> Result<(), Error> {
        let parameter0 = TYPE_CONTROL << 1 | packet << 3 | action;
        let parameter1 = DEPCFG_XFER_COMPLETE | DEPCFG_XFER_NOT_READY | (ep as u32) << 25;
        self.command(ep, DEPCMD_SETEPCONFIG, [parameter0, parameter1, 0])?;
        Ok(())
    }

    fn allocate_resource(&mut self, ep: u8) -> Result<(), Error> {
        if self.allocated & 1 << ep == 0 {
            self.command(ep, DEPCMD_SETTRANSFRESOURCE, [1, 0, 0])?;
            self.allocated |= 1 << ep;
        }
        Ok(())
    }

    fn enable(&mut self, ep: u8) {
        self.bus.update(DALEPENA, 0, 1 << ep);
    }

    /// Configures a bulk or interrupt endpoint and starts its transfer on a TRB the device doesn't own yet, after which
    /// Update Transfer is all it takes to hand over more. Returns the transfer's resource index.
    pub fn enable_endpoint(&mut self, ep: u8, kind: u32, packet: u32, interval: u8, trb: u64) -> Result<u32, Error> {
        let fifo = if ep & 1 != 0 { (ep as u32 >> 1) << 17 } else { 0 };
        let parameter0 = kind << 1 | packet << 3 | fifo | DEPCFG_ACTION_INIT;
        let mut parameter1 = DEPCFG_XFER_IN_PROGRESS | (ep as u32) << 25;
        if interval != 0 {
            parameter1 |= (interval as u32 - 1) << 16;
        }
        self.command(ep, DEPCMD_SETEPCONFIG, [parameter0, parameter1, 0])?;
        self.allocate_resource(ep)?;
        self.enable(ep);
        self.start_transfer(ep, trb)
    }

    pub fn start_transfer(&mut self, ep: u8, trb: u64) -> Result<u32, Error> {
        let value = self.command(ep, DEPCMD_STARTTRANSFER, [(trb >> 32) as u32, trb as u32, 0])?;
        Ok(value >> DEPCMD_PARAM_SHIFT & DEPCMD_RESOURCE_MASK)
    }

    /// The "no response" form: neither CMDACT nor CMDIOC, so there's nothing to wait for and the parameters aren't used.
    pub fn update_transfer(&mut self, ep: u8, resource: u32) {
        self.bus.write(depcmd(ep), DEPCMD_UPDATETRANSFER | resource << DEPCMD_PARAM_SHIFT);
    }

    /// Stops an endpoint's transfer and forgets its TRBs: the controller leaves them as they are, HWO included.
    pub fn end_transfer(&mut self, ep: u8, resource: u32) {
        self.bus.write(depcmdpar0(ep), 0);
        self.bus.write(depcmdpar1(ep), 0);
        self.bus.write(depcmdpar2(ep), 0);
        self.bus.write(depcmd(ep), DEPCMD_ENDTRANSFER | DEPCMD_HIPRI_FORCERM | DEPCMD_CMDACT | resource << DEPCMD_PARAM_SHIFT);
        self.bus.delay_us(END_TRANSFER_US);
    }

    /// Ends EP0's data stage in the form Linux uses for it, which has a completion to wait for.
    pub fn end_control_transfer(&mut self, ep: u8, resource: u32) -> Result<(), Error> {
        self.command(ep, DEPCMD_ENDTRANSFER | DEPCMD_CMDIOC | resource << DEPCMD_PARAM_SHIFT, [0; 3])?;
        Ok(())
    }

    pub fn disable(&mut self, ep: u8) {
        self.bus.update(DALEPENA, 1 << ep, 0);
    }

    pub fn set_stall(&mut self, ep: u8) -> Result<(), Error> {
        self.command(ep, DEPCMD_SETSTALL, [0; 3])?;
        Ok(())
    }

    /// Also resets the endpoint's data toggle, which is why a host's Clear Feature always comes through here.
    pub fn clear_stall(&mut self, ep: u8) -> Result<(), Error> {
        self.command(ep, DEPCMD_CLEARSTALL, [0; 3])?;
        Ok(())
    }

    pub fn set_address(&mut self, address: u32) {
        self.bus.update(DCFG, DCFG_DEVADDR_MASK, address << DCFG_DEVADDR_SHIFT);
    }

    pub fn now_us(&mut self) -> u64 {
        self.bus.now_us()
    }

    /// GHWPARAMS3's physical endpoints, all and IN (Linux core.h DWC3_NUM_EPS, DWC3_NUM_IN_EPS).
    pub fn endpoint_counts(&mut self) -> (u32, u32) {
        let params = self.bus.read(GHWPARAMS3);
        (params >> 12 & 0x3f, params >> 18 & 0x1f)
    }

    /// DSTS, for a report: halted, link state, speed and the frame number the host's SOFs advance.
    pub fn status(&mut self) -> u32 {
        self.bus.read(DSTS)
    }

    pub fn identity(&mut self) -> u32 {
        self.bus.read(GSNPSID)
    }

    pub fn high_speed(&mut self) -> bool {
        self.bus.read(DSTS) & DSTS_CONNECTSPD_MASK == DSTS_HIGHSPEED
    }

    /// Sends an endpoint command and waits for it, returning what DEPCMD then read.
    fn command(&mut self, ep: u8, command: u32, parameters: [u32; 3]) -> Result<u32, Error> {
        self.bus.write(depcmdpar0(ep), parameters[0]);
        self.bus.write(depcmdpar1(ep), parameters[1]);
        self.bus.write(depcmdpar2(ep), parameters[2]);
        self.bus.write(depcmd(ep), command | DEPCMD_CMDACT);
        let start = self.bus.now_us();
        loop {
            let value = self.bus.read(depcmd(ep));
            if value & DEPCMD_CMDACT == 0 {
                let status = value >> DEPCMD_STATUS_SHIFT & 0xf;
                if status != 0 {
                    return Err(Error::Command { ep, command: command & DEPCMD_CMD_MASK, status });
                }
                return Ok(value);
            }
            if self.bus.now_us().saturating_sub(start) >= COMMAND_US {
                return Err(Error::CommandTimeout { ep, command: command & DEPCMD_CMD_MASK });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_decode_as_linux_lays_them_out() {
        // XferNotReady on physical endpoint 1, control status.
        assert_eq!(
            Event::decode(1 << 1 | (EVENT_XFERNOTREADY as u32) << 6 | (STATUS_CONTROL_STATUS as u32) << 12),
            Event::Endpoint { ep: 1, kind: EVENT_XFERNOTREADY, status: STATUS_CONTROL_STATUS }
        );
        assert_eq!(
            Event::decode(EVENT_DEVICE | (DEVICE_SUSPEND as u32) << 8 | LINK_U3 << 16),
            Event::Device { kind: DEVICE_SUSPEND, info: LINK_U3 }
        );
        // A carkit event isn't a device event.
        assert_eq!(Event::decode(EVENT_DEVICE | 3 << 1), Event::Other(EVENT_DEVICE | 3 << 1));
    }
}
