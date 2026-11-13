//! The device as a host sees it: control transfers on EP0, chapter 9 requests, and the ECM or ACM function they turn on and off.
//!
//! A control transfer runs as Linux's `ep0.c` drives it. A SETUP TRB is always armed between transfers. A data stage starts at
//! once rather than on XferNotReady, because a host can answer with a new SETUP and the event would never come. The status stage
//! waits for XferNotReady(Status), the one point at which the controller says the host has moved on.
//!
//! A phone with no VBUS sensing gets no disconnect event when unplugged: `qcom` forces VBUS valid, so an unplug looks like the host
//! suspending the bus, and a replug begins with a USB reset. Both paths lead here to the same state as a first connection.
use crate::controller::{BULK_IN, BULK_OUT, Controller, EP0_IN, EP0_OUT, Event, NOTIFY_IN};
use crate::descriptors::{
    ADDRESS_BULK_IN, ADDRESS_BULK_OUT, ADDRESS_NOTIFY, CONFIGURATION, CONTROL_INTERFACE, Class, DATA_INTERFACE, EP0_PACKET,
    Identity, LINE_CODING, LINE_CODING_BYTES,
};
use crate::ecm::{Counters, Ecm};
use crate::regs::*;
use crate::trb::{self, CHN, CONTROL_DATA, CONTROL_SETUP, CONTROL_STATUS2, CONTROL_STATUS3, IOC, ISP_IMI, LST, Trb};
use crate::{Bus, Error, layout};
use alloc::vec::Vec;
use dma_memory::DmaMemory;
use oscar_ethernet::Link;

const GET_STATUS: u8 = 0;
const CLEAR_FEATURE: u8 = 1;
const SET_FEATURE: u8 = 3;
const SET_ADDRESS: u8 = 5;
const GET_DESCRIPTOR: u8 = 6;
const GET_CONFIGURATION: u8 = 8;
const SET_CONFIGURATION: u8 = 9;
const GET_INTERFACE: u8 = 10;
const SET_INTERFACE: u8 = 11;
const SET_ETHERNET_PACKET_FILTER: u8 = 0x43;
/// ACM's requests, as Linux f_acm's `acm_setup` takes them (CDC PSTN 1.2 section 6.3).
const SET_LINE_CODING: u8 = 0x20;
const GET_LINE_CODING: u8 = 0x21;
const SET_CONTROL_LINE_STATE: u8 = 0x22;
/// SET_CONTROL_LINE_STATE's DTR bit: a host program has the port open.
const DTR: u16 = 1;
const ENDPOINT_HALT: u16 = 0;
const DESCRIPTOR_DEVICE: u8 = 1;
const DESCRIPTOR_CONFIGURATION: u8 = 2;
const DESCRIPTOR_STRING: u8 = 3;
/// How many event-buffer reads one poll makes, so a busy link can't hold it forever.
const EVENT_BATCHES: usize = 8;
const EVENT_BATCH: usize = 32;
const LINK_MBPS: u32 = 480;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    /// A SETUP TRB is armed.
    Setup,
    Data,
    /// The data stage is over, or there wasn't one; the host hasn't yet asked for status.
    AwaitStatus,
    Status,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    /// No address yet, which also stands for not attached: it answers the same requests.
    Default,
    Address,
    Configured,
}

#[derive(Clone, Copy, Debug)]
struct Setup {
    request_type: u8,
    request: u8,
    value: u16,
    index: u16,
    length: u16,
}

impl Setup {
    fn parse(bytes: [u8; 8]) -> Setup {
        let word = |at: usize| u16::from_le_bytes([bytes[at], bytes[at + 1]]);
        Setup { request_type: bytes[0], request: bytes[1], value: word(2), index: word(4), length: word(6) }
    }
    fn is_in(self) -> bool {
        self.request_type & 0x80 != 0
    }
}

enum Reply {
    Stall,
    /// Nothing to send, so the status stage is next.
    Done,
    /// This many bytes are in the EP0 buffer.
    Data(usize),
}

/// What the host has done, for a screen line when nothing else reaches the host.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub resets: u32,
    pub connects: u32,
    pub suspends: u32,
    pub setups: u32,
    /// bmRequestType and bRequest of the last SETUP.
    pub last_request: (u8, u8),
    /// SET_CONFIGURATION(1)s taken.
    pub configured: u32,
    pub high_speed: bool,
}

pub struct Driver<B: Bus, D: DmaMemory> {
    hw: Controller<B>,
    dma: D,
    identity: Identity,
    ecm: Ecm,
    stage: Stage,
    state: State,
    three_stage: bool,
    expect_in: bool,
    /// A status TRB is running on this endpoint.
    status_ep: u8,
    /// The controller says a SETUP arrived before the stage it should have followed.
    setup_pending: bool,
    started: [bool; 2],
    resource: [u32; 2],
    high_speed: bool,
    suspended: bool,
    alternate: u8,
    /// ACM: the host's line coding and DTR/RTS.
    line_coding: [u8; LINE_CODING_BYTES],
    control_lines: u16,
    /// The request whose OUT data stage is running.
    out_request: Option<Setup>,
    stats: Stats,
}

impl<B: Bus, D: DmaMemory> Driver<B, D> {
    /// Finds the controller and stops it if it's running. Power and clocks must already be on, whoever turned them on. The
    /// caller then brings up the PHY, if that's needed, and calls `start`.
    pub fn attach(bus: B, dma: D, identity: Identity) -> Result<Driver<B, D>, Error> {
        // Linux's event buffer always starts on a page, being its own allocation. Nothing says it must; nothing has tried otherwise.
        assert!(dma.len() >= layout::BYTES && dma.device_address() % 4096 == 0);
        let serial = identity.class == Class::Acm;
        Ok(Driver {
            hw: Controller::attach(bus)?,
            dma,
            identity,
            ecm: Ecm::new(serial),
            stage: Stage::Setup,
            state: State::Default,
            three_stage: false,
            expect_in: false,
            status_ep: EP0_OUT,
            setup_pending: false,
            started: [false; 2],
            resource: [0; 2],
            high_speed: false,
            suspended: false,
            alternate: 0,
            line_coding: LINE_CODING,
            control_lines: 0,
            out_request: None,
            stats: Stats::default(),
        })
    }

    pub fn start(&mut self) -> Result<(), Error> {
        self.hw.initialize(self.dma.device_address() + layout::EVENTS as u64)?;
        let counters = self.ecm.counters;
        self.ecm = Ecm::new(self.identity.class == Class::Acm);
        self.ecm.counters = counters;
        self.control_lines = 0;
        self.out_request = None;
        self.state = State::Default;
        self.alternate = 0;
        self.suspended = false;
        self.started = [false; 2];
        self.setup_pending = false;
        self.start_setup()?;
        self.hw.enable_events();
        self.hw.run()
    }

    /// After a recoverable error: takes the device off the bus and brings it back, so the host enumerates it afresh.
    pub fn restart(&mut self) -> Result<(), Error> {
        self.hw.halt();
        self.start()
    }

    /// Takes the device off the bus and points the controller away from the DMA memory. If this returns false the controller
    /// wouldn't stop, and the memory has to stay as it is.
    pub fn stop(&mut self) -> bool {
        let _ = self.ep0_abort();
        let _ = self.ecm.disable_all(&mut self.hw);
        self.hw.shut_down()
    }

    pub fn counters(&self) -> Counters {
        self.ecm.counters
    }

    pub fn stats(&self) -> Stats {
        self.stats
    }

    /// ACM: configured, not suspended, and a host program has the port open (DTR). Data sent before that could be read and
    /// dropped by a host driver with no reader, so the console holds it until then, as TinyUSB's `tud_cdc_connected` does.
    pub fn console_open(&self) -> bool {
        self.identity.class == Class::Acm && self.link().up && self.control_lines & DTR != 0
    }

    /// Transfers queued for the host that it hasn't read.
    pub fn send_backlog(&self) -> usize {
        self.ecm.send_backlog()
    }

    /// DSTS and GSNPSID, for a report.
    pub fn core_status(&mut self) -> (u32, u32) {
        (self.hw.status(), self.hw.identity())
    }

    /// The core's own clock, for timing what the host does.
    pub fn now_us(&mut self) -> u64 {
        self.hw.now_us()
    }

    /// Up once the host has opened the data interface, until it resets, suspends or leaves.
    pub fn link(&self) -> Link {
        let up = self.state == State::Configured && self.ecm.is_open() && !self.suspended;
        Link { up, mbps: if up { LINK_MBPS } else { 0 } }
    }

    /// Handles what the controller has to report. True if there was anything.
    pub fn poll(&mut self) -> Result<bool, Error> {
        let mut any = false;
        for _ in 0..EVENT_BATCHES {
            let mut events = [0; EVENT_BATCH];
            let count = self.hw.read_events(&self.dma, &mut events)?;
            for word in &events[..count] {
                self.dispatch(Event::decode(*word))?;
            }
            any |= count != 0;
            if count < EVENT_BATCH {
                break;
            }
        }
        self.ecm.reclaim_sent(&self.dma);
        Ok(any)
    }

    pub fn can_send(&self, length: usize) -> bool {
        self.link().up && self.ecm.can_send(length)
    }
    pub fn send(&mut self, frame: &[u8]) {
        self.ecm.send(&self.dma, frame);
    }
    /// Copies out the next received frame, if one has finished. `out` is left empty for a frame that didn't qualify.
    pub fn receive(&mut self, out: &mut Vec<u8>) -> Option<()> {
        self.ecm.receive(&self.dma, out)
    }
    /// Tells the controller about whatever `send` and `receive` queued.
    pub fn commit(&mut self) {
        self.ecm.commit(&mut self.hw);
    }

    fn dispatch(&mut self, event: Event) -> Result<(), Error> {
        match event {
            Event::Endpoint { ep: ep @ (EP0_OUT | EP0_IN), kind, status } => self.ep0_event(ep, kind, status),
            Event::Endpoint { ep, kind: EVENT_XFERINPROGRESS | EVENT_XFERCOMPLETE, status } => {
                self.ecm.on_event(&mut self.hw, &self.dma, ep, status)
            }
            Event::Endpoint { .. } => Ok(()),
            Event::Device { kind: DEVICE_DISCONNECT | DEVICE_RESET, .. } => self.end_session(event),
            Event::Device { kind: DEVICE_CONNECT_DONE, .. } => self.connect_done(),
            Event::Device { kind: DEVICE_WAKEUP, .. } => {
                self.suspended = false;
                Ok(())
            }
            Event::Device { kind: DEVICE_SUSPEND, info } => {
                if info & 0xf == LINK_U3 {
                    self.suspended = true;
                    self.stats.suspends += 1;
                }
                Ok(())
            }
            Event::Device { kind: DEVICE_OVERFLOW, .. } => Err(Error::EventOverflow),
            Event::Device { .. } | Event::Other(_) => Ok(()),
        }
    }

    /// Ends whatever was going on. A host's reset also clears the address; a disconnect gets a reset when it comes back.
    fn end_session(&mut self, event: Event) -> Result<(), Error> {
        self.suspended = false;
        self.ep0_abort()?;
        self.ecm.disable_all(&mut self.hw)?;
        self.state = State::Default;
        self.alternate = 0;
        self.control_lines = 0;
        self.out_request = None;
        if matches!(event, Event::Device { kind: DEVICE_RESET, .. }) {
            self.hw.set_address(0);
            self.stats.resets += 1;
        }
        Ok(())
    }

    /// The host has picked a speed, so EP0 can have the right packet size.
    fn connect_done(&mut self) -> Result<(), Error> {
        self.high_speed = self.hw.high_speed();
        self.stats.connects += 1;
        self.stats.high_speed = self.high_speed;
        self.hw.configure_ep0(EP0_OUT, EP0_PACKET, DEPCFG_ACTION_MODIFY)?;
        self.hw.configure_ep0(EP0_IN, EP0_PACKET, DEPCFG_ACTION_MODIFY)
    }

    fn ep0_event(&mut self, ep: u8, kind: u8, status: u8) -> Result<(), Error> {
        match kind {
            EVENT_XFERCOMPLETE => {
                let done = trb::fetch(&self.dma, layout::EP0_TRB);
                // After an abort, a late event can arrive for a TRB since replaced: the new SETUP's still has HWO set.
                if self.stage == Stage::Setup && (ep != EP0_OUT || done.owned_by_device()) {
                    return Ok(());
                }
                self.started[ep as usize] = false;
                self.resource[ep as usize] = 0;
                self.setup_pending = false;
                match self.stage {
                    Stage::Setup => self.setup_received(),
                    Stage::Data => self.data_finished(ep, done),
                    Stage::Status => self.start_setup(),
                    Stage::AwaitStatus => Ok(()),
                }
            }
            EVENT_XFERNOTREADY => match status {
                STATUS_CONTROL_DATA if self.stage == Stage::Data && (ep == EP0_IN) != self.expect_in => {
                    // The host wants the data stage we didn't start.
                    self.ep0_end(self.expect_in as u8)?;
                    self.stall_and_restart()
                }
                STATUS_CONTROL_STATUS if self.stage == Stage::AwaitStatus => {
                    if self.setup_pending {
                        self.stall_and_restart()
                    } else {
                        self.start_status(ep)
                    }
                }
                _ => Ok(()),
            },
            _ => Ok(()),
        }
    }

    fn data_finished(&mut self, ep: u8, done: Trb) -> Result<(), Error> {
        self.stage = Stage::AwaitStatus;
        let request = self.out_request.take();
        if done.status() == trb::STATUS_SETUP_PENDING {
            self.setup_pending = true;
        } else if ep == EP0_IN && done.remaining() != 0 {
            return self.stall_and_restart();
        } else if let (EP0_OUT, Some(setup)) = (ep, request) {
            // A short packet ends the stage early; Linux f_acm halts EP0 for a line coding of the wrong length.
            let asked = setup.length as u32;
            let got = asked.next_multiple_of(EP0_PACKET).saturating_sub(done.remaining());
            if got != asked {
                return self.stall_and_restart();
            }
            let mut bytes = [0; LINE_CODING_BYTES];
            self.dma.invalidate(layout::EP0_DATA, LINE_CODING_BYTES);
            self.dma.read(layout::EP0_DATA, &mut bytes);
            self.line_coding = bytes;
        }
        Ok(())
    }

    /// The one request here that takes data from the host: SET_LINE_CODING, while configured, of exactly its length.
    fn takes_out_data(&self, setup: Setup) -> bool {
        self.identity.class == Class::Acm
            && self.state == State::Configured
            && (setup.request_type, setup.request) == (0x21, SET_LINE_CODING)
            && setup.index == CONTROL_INTERFACE
            && setup.length as usize == LINE_CODING_BYTES
    }

    /// An OUT data stage. The controller takes OUT transfers only in whole packets (Linux `__dwc3_ep0_do_control_data` adds a
    /// bounce TRB for the rest), so the TRB is one packet long and the host's short packet ends it.
    fn start_out_data(&mut self, setup: Setup) -> Result<(), Error> {
        self.stage = Stage::Data;
        self.out_request = Some(setup);
        let size = (setup.length as u32).next_multiple_of(EP0_PACKET);
        debug_assert!(size as usize <= layout::EP0_DATA_BYTES);
        let pointer = self.dma.device_address() + layout::EP0_DATA as u64;
        self.dma.invalidate(layout::EP0_TRB, 32);
        trb::publish(&self.dma, layout::EP0_TRB, Trb { pointer, size, control: CONTROL_DATA | ISP_IMI | IOC | LST });
        self.ep0_kick(EP0_OUT)
    }

    fn start_setup(&mut self) -> Result<(), Error> {
        self.stage = Stage::Setup;
        if self.started[EP0_OUT as usize] {
            return Ok(());
        }
        let pointer = self.dma.device_address() + layout::EP0_SETUP as u64;
        self.ep0_transfer(EP0_OUT, Trb { pointer, size: 8, control: CONTROL_SETUP | ISP_IMI | IOC | LST })
    }

    fn start_status(&mut self, ep: u8) -> Result<(), Error> {
        self.stage = Stage::Status;
        self.status_ep = ep;
        let pointer = self.dma.device_address() + layout::EP0_SETUP as u64;
        let kind = if self.three_stage { CONTROL_STATUS3 } else { CONTROL_STATUS2 };
        self.ep0_transfer(ep, Trb { pointer, size: 0, control: kind | ISP_IMI | IOC | LST })
    }

    /// Runs one TRB on EP0.
    fn ep0_transfer(&mut self, ep: u8, first: Trb) -> Result<(), Error> {
        self.dma.invalidate(layout::EP0_TRB, 32);
        trb::publish(&self.dma, layout::EP0_TRB, first);
        self.ep0_kick(ep)
    }

    fn ep0_kick(&mut self, ep: u8) -> Result<(), Error> {
        self.resource[ep as usize] = self.hw.start_transfer(ep, self.dma.device_address() + layout::EP0_TRB as u64)?;
        self.started[ep as usize] = true;
        Ok(())
    }

    fn ep0_end(&mut self, ep: u8) -> Result<(), Error> {
        if self.started[ep as usize] {
            self.started[ep as usize] = false;
            self.hw.end_control_transfer(ep, self.resource[ep as usize])?;
        }
        Ok(())
    }

    /// The control pipe's answer to a request it won't do. The stall lasts until the next SETUP.
    fn stall_and_restart(&mut self) -> Result<(), Error> {
        self.hw.set_stall(EP0_OUT)?;
        self.setup_pending = false;
        self.start_setup()
    }

    /// Returns EP0 to waiting for SETUP from any stage, as a USB reset needs. Bulk End Transfers must wait for this: the
    /// controller won't process them while a SETUP is stuck with no TRB to land in.
    fn ep0_abort(&mut self) -> Result<(), Error> {
        match self.stage {
            Stage::Setup => return Ok(()),
            Stage::Data => self.ep0_end(self.expect_in as u8)?,
            Stage::Status => self.ep0_end(self.status_ep)?,
            Stage::AwaitStatus => {}
        }
        self.stall_and_restart()
    }

    fn setup_received(&mut self) -> Result<(), Error> {
        self.dma.invalidate(layout::EP0_SETUP, 8);
        let mut bytes = [0; 8];
        self.dma.read(layout::EP0_SETUP, &mut bytes);
        let setup = Setup::parse(bytes);
        self.stats.setups += 1;
        self.stats.last_request = (setup.request_type, setup.request);
        self.three_stage = setup.length != 0;
        self.expect_in = self.three_stage && setup.is_in();
        // Only ACM's line coding takes data from the host; Linux's f_ecm stalls the ECM ones that would.
        if self.three_stage && !setup.is_in() && self.takes_out_data(setup) {
            return self.start_out_data(setup);
        }
        let reply = if self.three_stage && !setup.is_in() { Reply::Stall } else { self.request(setup)? };
        match reply {
            Reply::Stall => self.stall_and_restart(),
            Reply::Done if self.three_stage => self.stall_and_restart(),
            Reply::Done => {
                self.stage = Stage::AwaitStatus;
                Ok(())
            }
            Reply::Data(length) => self.start_data(length, setup.length as usize),
        }
    }

    /// A reply shorter than asked for must end in a short packet, so one that's a whole number of packets needs a zero-length
    /// one after it, as a second TRB.
    fn start_data(&mut self, length: usize, asked: usize) -> Result<(), Error> {
        self.stage = Stage::Data;
        self.dma.flush(layout::EP0_DATA, length);
        let pointer = self.dma.device_address() + layout::EP0_DATA as u64;
        self.dma.invalidate(layout::EP0_TRB, 32);
        if length < asked && length % EP0_PACKET as usize == 0 && length != 0 {
            trb::publish(&self.dma, layout::EP0_TRB + 16, Trb { pointer, size: 0, control: CONTROL_DATA | ISP_IMI | IOC | LST });
            trb::publish(&self.dma, layout::EP0_TRB, Trb { pointer, size: length as u32, control: CONTROL_DATA | ISP_IMI | CHN });
        } else {
            trb::publish(
                &self.dma,
                layout::EP0_TRB,
                Trb { pointer, size: length as u32, control: CONTROL_DATA | ISP_IMI | IOC | LST },
            );
        }
        self.ep0_kick(EP0_IN)
    }

    fn reply(&mut self, setup: Setup, bytes: &[u8]) -> Reply {
        if setup.length == 0 {
            return Reply::Done;
        }
        let length = bytes.len().min(setup.length as usize).min(layout::EP0_DATA_BYTES);
        self.dma.write(layout::EP0_DATA, &bytes[..length]);
        Reply::Data(length)
    }

    /// What the host's request does, for the kinds of request this device answers: standard requests, ECM's packet filter and
    /// ACM's line requests.
    fn request(&mut self, setup: Setup) -> Result<Reply, Error> {
        let acm = self.identity.class == Class::Acm;
        match (setup.request_type, setup.request) {
            (0x80, GET_DESCRIPTOR) => Ok(self.get_descriptor(setup)),
            (0x80 | 0x81 | 0x82, GET_STATUS) => Ok(self.get_status(setup)),
            (0x00, SET_ADDRESS) => Ok(self.set_address(setup)),
            (0x80, GET_CONFIGURATION) => {
                let value = if self.state == State::Configured { CONFIGURATION as u8 } else { 0 };
                Ok(self.reply(setup, &[value]))
            }
            (0x00, SET_CONFIGURATION) => self.set_configuration(setup),
            (0x81, GET_INTERFACE) if self.state == State::Configured && acm => Ok(match setup.index {
                CONTROL_INTERFACE | DATA_INTERFACE => self.reply(setup, &[0]),
                _ => Reply::Stall,
            }),
            (0x81, GET_INTERFACE) if self.state == State::Configured => Ok(match setup.index {
                CONTROL_INTERFACE => self.reply(setup, &[0]),
                DATA_INTERFACE => self.reply(setup, &[self.alternate]),
                _ => Reply::Stall,
            }),
            (0x01, SET_INTERFACE) if self.state == State::Configured => self.set_interface(setup),
            (0x02, CLEAR_FEATURE) if setup.value == ENDPOINT_HALT => self.clear_halt(setup),
            (0x02, SET_FEATURE) if setup.value == ENDPOINT_HALT => self.set_halt(setup),
            // The filter says what the host wants forwarded, and netd is one peer on a cable: everything is.
            (0x21, SET_ETHERNET_PACKET_FILTER) if !acm && setup.index == CONTROL_INTERFACE && self.state == State::Configured => {
                Ok(Reply::Done)
            }
            (0x21, SET_CONTROL_LINE_STATE) if acm && setup.index == CONTROL_INTERFACE && self.state == State::Configured => {
                self.control_lines = setup.value;
                Ok(Reply::Done)
            }
            (0xa1, GET_LINE_CODING) if acm && setup.index == CONTROL_INTERFACE && self.state == State::Configured => {
                let coding = self.line_coding;
                Ok(self.reply(setup, &coding))
            }
            _ => Ok(Reply::Stall),
        }
    }

    fn get_descriptor(&mut self, setup: Setup) -> Reply {
        let index = setup.value as u8;
        match (setup.value >> 8) as u8 {
            DESCRIPTOR_DEVICE => {
                let bytes = self.identity.device();
                self.reply(setup, &bytes)
            }
            DESCRIPTOR_CONFIGURATION if index == 0 => {
                let bytes = self.identity.configuration();
                self.reply(setup, &bytes)
            }
            DESCRIPTOR_STRING => match self.identity.string(index) {
                Some(bytes) => self.reply(setup, &bytes),
                None => Reply::Stall,
            },
            // Device qualifier and other-speed configuration: this runs at high speed only, and a request error is what a host
            // gets from any device without another speed.
            _ => Reply::Stall,
        }
    }

    fn get_status(&mut self, setup: Setup) -> Reply {
        let status = match setup.request_type & 0x1f {
            0 => 0,
            1 if setup.index <= DATA_INTERFACE => 0,
            2 => match self.physical_endpoint(setup.index) {
                Some(EP0_OUT | EP0_IN) => 0,
                Some(ep) => match self.ecm.halted(ep) {
                    Some(halted) => halted as u16,
                    None => return Reply::Stall,
                },
                None => return Reply::Stall,
            },
            _ => return Reply::Stall,
        };
        self.reply(setup, &status.to_le_bytes())
    }

    fn physical_endpoint(&self, address: u16) -> Option<u8> {
        match address {
            0x00 => Some(EP0_OUT),
            0x80 => Some(EP0_IN),
            ADDRESS_BULK_OUT => Some(BULK_OUT),
            ADDRESS_BULK_IN => Some(BULK_IN),
            ADDRESS_NOTIFY => Some(NOTIFY_IN),
            _ => None,
        }
    }

    /// Takes effect in the status stage; the controller applies it at the end of the transfer.
    fn set_address(&mut self, setup: Setup) -> Reply {
        if setup.value > 127 || self.state == State::Configured {
            return Reply::Stall;
        }
        self.hw.set_address(setup.value as u32);
        self.state = if setup.value == 0 { State::Default } else { State::Address };
        Reply::Done
    }

    fn set_configuration(&mut self, setup: Setup) -> Result<Reply, Error> {
        match (self.state, setup.value) {
            (State::Default, _) => Ok(Reply::Stall),
            (State::Address, 0) => Ok(Reply::Done),
            (State::Configured, 0) => {
                self.ecm.disable_all(&mut self.hw)?;
                self.alternate = 0;
                self.state = State::Address;
                Ok(Reply::Done)
            }
            // At full speed, the bulk endpoints this describes wouldn't be legal.
            (_, CONFIGURATION) if !self.high_speed => Ok(Reply::Stall),
            (State::Address, CONFIGURATION) => {
                // Takes back every transfer resource but EP0's.
                self.hw.start_config(2)?;
                self.enable_function()?;
                self.state = State::Configured;
                self.stats.configured += 1;
                Ok(Reply::Done)
            }
            (State::Configured, CONFIGURATION) => {
                self.ecm.disable_all(&mut self.hw)?;
                self.alternate = 0;
                self.enable_function()?;
                self.stats.configured += 1;
                Ok(Reply::Done)
            }
            _ => Ok(Reply::Stall),
        }
    }

    /// ECM's data endpoints wait for alternate setting 1; ACM's have no alternate setting, so they start with the configuration.
    fn enable_function(&mut self) -> Result<(), Error> {
        self.control_lines = 0;
        self.ecm.enable_notify(&mut self.hw, &self.dma)?;
        if self.identity.class == Class::Acm {
            self.ecm.open(&mut self.hw, &self.dma)?;
        }
        Ok(())
    }

    fn set_interface(&mut self, setup: Setup) -> Result<Reply, Error> {
        if self.identity.class == Class::Acm {
            // Setting 0 again resets the host's data toggles, so the endpoints restart as Linux f_acm's `acm_set_alt` restarts
            // them; what was queued is lost.
            return match (setup.index, setup.value) {
                (CONTROL_INTERFACE, 0) => Ok(Reply::Done),
                (DATA_INTERFACE, 0) => {
                    self.ecm.close(&mut self.hw)?;
                    self.ecm.open(&mut self.hw, &self.dma)?;
                    Ok(Reply::Done)
                }
                _ => Ok(Reply::Stall),
            };
        }
        match (setup.index, setup.value) {
            (CONTROL_INTERFACE, 0) => Ok(Reply::Done),
            (DATA_INTERFACE, alternate @ (0 | 1)) => {
                self.ecm.close(&mut self.hw)?;
                self.alternate = alternate as u8;
                if alternate == 1 {
                    self.ecm.open(&mut self.hw, &self.dma)?;
                }
                Ok(Reply::Done)
            }
            _ => Ok(Reply::Stall),
        }
    }

    fn set_halt(&mut self, setup: Setup) -> Result<Reply, Error> {
        Ok(match self.physical_endpoint(setup.index) {
            Some(EP0_OUT | EP0_IN) | None => Reply::Stall,
            Some(ep) => {
                if self.ecm.set_halt(&mut self.hw, ep)? {
                    Reply::Done
                } else {
                    Reply::Stall
                }
            }
        })
    }

    fn clear_halt(&mut self, setup: Setup) -> Result<Reply, Error> {
        Ok(match self.physical_endpoint(setup.index) {
            // The controller clears EP0's stall itself when the next SETUP arrives.
            Some(EP0_OUT | EP0_IN) => Reply::Done,
            None => Reply::Stall,
            Some(ep) => {
                if self.ecm.clear_halt(&mut self.hw, &self.dma, ep)? {
                    Reply::Done
                } else {
                    Reply::Stall
                }
            }
        })
    }
}
