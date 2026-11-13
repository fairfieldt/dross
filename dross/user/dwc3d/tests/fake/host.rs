//! A scripted USB host and a stand-in for netd, around a driver running on the fake. All of it runs on one thread: each loop gives the
//! driver a turn, then issues a token as a host controller would and retries on NAK, up to a bound.
use super::{ControlStage, Dma, EP0_IN, EP0_OUT, Fake, FakeBus, Memory, Token};
use dwc3d::descriptors::{Class, Ports, ports};
use dwc3d::Error;
use dwc3d::console::{Console, Source};
use dwc3d::descriptors::{DEVICE_MAC, Identity, Macs};
use dwc3d::gadget::Driver;
use dwc3d::layout;
use dwc3d::oeth::{Channel, ChannelError, Front};
use oscar_ethernet::{Info, Link, MAX_PACKET, Packet, decode, encode};
use std::cell::{RefCell, RefMut};
use std::collections::VecDeque;
use std::rc::Rc;

/// More turns than any operation should need. Running out means something is stuck.
const TURNS: usize = 2000;
pub const GET_DESCRIPTOR: u8 = 6;

#[derive(Debug, PartialEq, Eq)]
pub enum HostError {
    Stall,
    Timeout,
}

/// How a host ends a frame that's a whole number of packets. Linux's `usbnet` adds a byte instead of a zero-length packet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ending {
    ZeroLengthPacket,
    PadByte,
}

#[derive(Default)]
pub struct Pipe {
    pub to_netd: VecDeque<Vec<u8>>,
    /// None means netd always keeps up.
    pub capacity: Option<usize>,
    pub from_netd: VecDeque<Vec<u8>>,
    pub closed: bool,
}

impl Channel for Pipe {
    fn send(&mut self, packet: &[u8]) -> Result<(), ChannelError> {
        if self.closed {
            return Err(ChannelError::Closed);
        }
        if self.capacity.is_some_and(|capacity| self.to_netd.len() >= capacity) {
            return Err(ChannelError::Full);
        }
        self.to_netd.push_back(packet.to_vec());
        Ok(())
    }
    fn receive(&mut self, packet: &mut [u8]) -> Result<Option<usize>, ChannelError> {
        if self.closed {
            return Err(ChannelError::Closed);
        }
        let Some(next) = self.from_netd.pop_front() else { return Ok(None) };
        packet[..next.len()].copy_from_slice(&next);
        Ok(Some(next.len()))
    }
}

/// What netd sees, decoded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Got {
    Info(Info),
    Frame(Vec<u8>),
    Link(Link),
}

/// Lines for the console, as the kernel log gives them.
#[derive(Default)]
pub struct Lines(pub VecDeque<Vec<u8>>);

impl Source for Lines {
    fn next(&mut self, out: &mut Vec<u8>) -> bool {
        match self.0.pop_front() {
            Some(line) => {
                out.extend_from_slice(&line);
                true
            }
            None => false,
        }
    }
}

pub struct World {
    pub fake: Rc<RefCell<Fake>>,
    pub memory: Rc<Memory>,
    pub driver: Driver<FakeBus, Dma>,
    /// The network front (polled when there is a network function), and the console and its source.
    pub front: Front,
    pub network: bool,
    pub console: Option<(Console, Lines)>,
    pub pipe: Pipe,
    /// The address the host uses.
    pub address: u32,
    /// The network function's endpoints and the console's; the same function's when there is one.
    pub net: Ports,
    pub con: Ports,
    /// Bytes of an IN frame not yet ended by a short packet.
    partial: Vec<u8>,
    /// OUT packets not yet accepted, the next first.
    pub out_queue: VecDeque<Vec<u8>>,
}

impl World {
    pub fn fresh() -> World {
        Self::with(|_| {}).unwrap()
    }

    /// With the controller as `prepare` leaves it.
    pub fn with(prepare: impl FnOnce(&mut Fake)) -> Result<World, Error> {
        Self::with_identity(prepare, Identity::new(Macs::from_device(DEVICE_MAC).unwrap()))
    }

    pub fn with_identity(prepare: impl FnOnce(&mut Fake), identity: Identity) -> Result<World, Error> {
        let memory = Memory::new(layout::BYTES);
        let fake = Rc::new(RefCell::new(Fake::new(memory.clone())));
        prepare(&mut fake.borrow_mut());
        let mac = identity.macs.device;
        let at = |class| ports(identity.functions.iter().position(|&c| c == class).unwrap_or(0));
        let (net, con) = (at(Class::Ecm), at(Class::Acm));
        let has_console = identity.functions.contains(&Class::Acm);
        let has_network = identity.functions.contains(&Class::Ecm);
        let mut driver = Driver::attach(FakeBus(fake.clone()), Dma(memory.clone()), identity)?;
        driver.start()?;
        let mut pipe = Pipe::default();
        let console = has_console.then(|| (Console::new(), Lines::default()));
        let front = Front::start(&mut pipe, mac)?;
        if !has_network {
            pipe.to_netd.clear();
        }
        Ok(World {
            fake,
            memory,
            driver,
            front: Some(front).filter(|_| has_network).unwrap_or_else(|| Front::start(&mut Pipe::default(), mac).unwrap()),
            network: has_network,
            console,
            pipe,
            address: 0,
            net,
            con,
            partial: Vec::new(),
            out_queue: VecDeque::new(),
        })
    }

    /// The ACM console instead of ECM.
    pub fn console() -> World {
        Self::with_identity(|_| {}, Identity::console(Macs::from_device(DEVICE_MAC).unwrap())).unwrap()
    }

    /// The console at interfaces 0-1 and the network at 2-3.
    pub fn composite() -> World {
        Self::with_identity(|_| {}, Identity::console_and_network(Macs::from_device(DEVICE_MAC).unwrap())).unwrap()
    }

    /// A Mac's order for both functions [inference: never run against a Mac]: descriptors, the configuration, ECM's data
    /// interface to setting 0, its MAC string, setting 1, the packet filter, then a program opening the console.
    pub fn enumerate_composite(&mut self) -> Result<Vec<u8>, HostError> {
        let configuration = self.enumerate_console()?;
        let (control, data) = (self.net.control_interface as u8, self.net.data_interface as u8);
        self.set_interface(data, 0)?;
        self.get_descriptor(3, 4, 26)?;
        self.set_interface(data, 1)?;
        self.control([0x21, 0x43, 0x1f, 0, control, 0, 0, 0])?;
        self.open_console()?;
        Ok(configuration)
    }

    pub fn hw(&self) -> RefMut<'_, Fake> {
        self.fake.borrow_mut()
    }

    /// The driver's turn, as the native loop takes it.
    pub fn try_turn(&mut self) -> Result<(), Error> {
        self.driver.poll()?;
        if let Some((console, lines)) = &mut self.console {
            console.poll(&mut self.driver, lines);
        }
        if self.network {
            self.front.poll(&mut self.driver, &mut self.pipe)?;
        }
        self.pump_out();
        Ok(())
    }

    pub fn turn(&mut self) {
        self.try_turn().expect("driver error");
    }

    pub fn turns(&mut self, count: usize) {
        for _ in 0..count {
            self.turn();
        }
    }

    /// Lets the driver see the host's reset and connect-done, with the host starting over at address 0.
    pub fn reset_bus(&mut self) {
        self.address = 0;
        self.partial.clear();
        self.out_queue.clear();
        self.hw().bus_reset();
        self.turn();
    }

    pub fn control(&mut self, setup: [u8; 8]) -> Result<Vec<u8>, HostError> {
        let length = u16::from_le_bytes([setup[6], setup[7]]) as usize;
        self.send_setup(setup)?;
        if setup[0] & 0x80 == 0 && length > 0 {
            // This fake doesn't take OUT data, and no request here has any: the device must refuse it.
            return match self.next_control_token(EP0_OUT, ControlStage::Data)? {
                Token::Stall => Err(HostError::Stall),
                other => panic!("OUT data stage answered {other:?}"),
            };
        }
        let mut data = Vec::new();
        if length > 0 {
            loop {
                let Token::Data(packet) = self.next_control_token(EP0_IN, ControlStage::Data)? else {
                    panic!("IN data stage ended without data")
                };
                let short = packet.len() < 64;
                data.extend_from_slice(&packet);
                assert!(data.len() <= length, "the device sent more than the host asked for");
                if short || data.len() == length {
                    break;
                }
            }
        }
        // The status stage goes the other way from the data; with no data, it's IN.
        let ep = if length > 0 { EP0_OUT } else { EP0_IN };
        match self.next_control_token(ep, ControlStage::Status)? {
            Token::Ack => Ok(data),
            other => panic!("status stage answered {other:?}"),
        }
    }

    /// A request with an OUT data stage: the data in packets, then an IN status stage.
    pub fn control_out(&mut self, setup: [u8; 8], data: &[u8]) -> Result<(), HostError> {
        assert_eq!(u16::from_le_bytes([setup[6], setup[7]]) as usize, data.len());
        self.send_setup(setup)?;
        let mut packets: Vec<&[u8]> = data.chunks(64).collect();
        if data.len() % 64 == 0 {
            packets.push(&[]);
        }
        for packet in packets {
            let address = self.address;
            let mut sent = false;
            for _ in 0..TURNS {
                self.turn();
                match self.hw().control_out(address, packet) {
                    Token::Nak => continue,
                    Token::Ack => {
                        sent = true;
                        break;
                    }
                    Token::Stall => return Err(HostError::Stall),
                    Token::Silence => return Err(HostError::Timeout),
                    other => panic!("OUT data answered {other:?}"),
                }
            }
            if !sent {
                return Err(HostError::Timeout);
            }
            if packet.len() < 64 {
                break;
            }
        }
        match self.next_control_token(EP0_IN, ControlStage::Status)? {
            Token::Ack => Ok(()),
            other => panic!("status stage answered {other:?}"),
        }
    }

    /// Enumerates the console in a Mac's order, as far as the descriptors go [inference: never run against a Mac].
    pub fn enumerate_console(&mut self) -> Result<Vec<u8>, HostError> {
        self.reset_bus();
        self.get_descriptor(1, 0, 8)?;
        self.reset_bus();
        self.set_address(5)?;
        self.get_descriptor(1, 0, 18)?;
        assert_eq!(self.get_descriptor(6, 0, 10), Err(HostError::Stall));
        let head = self.get_descriptor(2, 0, 9)?;
        let configuration = self.get_descriptor(2, 0, u16::from_le_bytes([head[2], head[3]]))?;
        for index in 0..=3 {
            self.get_descriptor(3, index, 255)?;
        }
        self.set_configuration(1)?;
        Ok(configuration)
    }

    /// What a host program opening the port makes its driver send, as Linux `cdc-acm` and termios do: the line coding, then
    /// DTR and RTS.
    pub fn open_console(&mut self) -> Result<(), HostError> {
        let i = self.con.control_interface as u8;
        let coding = self.control([0xa1, 0x21, 0, 0, i, 0, 7, 0])?;
        assert_eq!(coding.len(), 7);
        self.control_out([0x21, 0x20, 0, 0, i, 0, 7, 0], &[0x80, 0x25, 0, 0, 0, 0, 8])?;
        self.control([0x21, 0x22, 3, 0, i, 0, 0, 0]).map(|_| ())
    }

    /// Everything the console sends until it has nothing more for a few turns.
    pub fn read_console(&mut self) -> Vec<u8> {
        let mut text = Vec::new();
        let mut idle = 0;
        while idle < 8 {
            self.turn();
            let address = self.address;
            let ep = self.con.bulk_in as usize;
            match self.hw().in_token(address, ep) {
                Token::Data(packet) => {
                    text.extend_from_slice(&packet);
                    idle = 0;
                }
                Token::Nak | Token::Silence => idle += 1,
                other => panic!("console IN answered {other:?}"),
            }
        }
        text
    }

    /// What a host program writing to the port sends: one OUT packet, taken over the next turns.
    pub fn write_console(&mut self, bytes: &[u8]) {
        let address = self.address;
        let ep = self.con.bulk_out as usize;
        for _ in 0..TURNS {
            self.turn();
            match self.fake.borrow_mut().out_token(address, ep, bytes) {
                Token::Ack => break,
                Token::Nak | Token::Silence => {}
                other => panic!("console OUT answered {other:?}"),
            }
        }
        for _ in 0..4 {
            self.turn();
        }
    }

    pub fn log(&mut self, line: &str) {
        self.console.as_mut().expect("a console world").1 .0.push_back(line.as_bytes().to_vec());
    }

    /// Sends a SETUP and runs until the controller has taken it.
    pub fn send_setup(&mut self, setup: [u8; 8]) -> Result<(), HostError> {
        let address = self.address;
        match self.hw().setup(address, setup) {
            Token::Ack => {}
            Token::Silence => return Err(HostError::Timeout),
            other => panic!("SETUP answered {other:?}"),
        }
        for _ in 0..TURNS {
            self.turn();
            if self.hw().setup_delivered() {
                return Ok(());
            }
        }
        Err(HostError::Timeout)
    }

    /// Retries a token past NAKs. STALL comes back as an error, except where the caller is looking for it.
    pub fn next_control_token(&mut self, ep: usize, stage: ControlStage) -> Result<Token, HostError> {
        let address = self.address;
        for _ in 0..TURNS {
            self.turn();
            let token = self.hw().control_token(address, ep, stage);
            match token {
                Token::Nak => continue,
                Token::Silence => return Err(HostError::Timeout),
                Token::Stall if stage == ControlStage::Status || ep == EP0_IN => return Err(HostError::Stall),
                token => return Ok(token),
            }
        }
        Err(HostError::Timeout)
    }

    pub fn get_descriptor(&mut self, kind: u8, index: u8, length: u16) -> Result<Vec<u8>, HostError> {
        let length = length.to_le_bytes();
        self.control([0x80, GET_DESCRIPTOR, index, kind, 0, 0, length[0], length[1]])
    }

    pub fn set_address(&mut self, address: u8) -> Result<(), HostError> {
        self.control([0x00, 5, address, 0, 0, 0, 0, 0])?;
        self.address = address as u32;
        Ok(())
    }

    pub fn set_configuration(&mut self, value: u8) -> Result<(), HostError> {
        self.control([0x00, 9, value, 0, 0, 0, 0, 0]).map(|_| ())
    }

    pub fn set_interface(&mut self, interface: u8, alternate: u8) -> Result<(), HostError> {
        self.control([0x01, 11, alternate, 0, interface, 0, 0, 0]).map(|_| ())
    }

    /// A host's enumeration in Linux's order: its "new scheme" reads 64 bytes of device descriptor at address 0, then resets again.
    pub fn enumerate(&mut self) -> Result<Vec<u8>, HostError> {
        self.reset_bus();
        let first = self.get_descriptor(1, 0, 64)?;
        assert_eq!(first.len(), 18, "a 64-byte read of the device descriptor returns all 18 bytes");
        self.reset_bus();
        self.set_address(9)?;
        let device = self.get_descriptor(1, 0, 18)?;
        assert_eq!(first, device);
        let head = self.get_descriptor(2, 0, 9)?;
        let total = u16::from_le_bytes([head[2], head[3]]);
        let configuration = self.get_descriptor(2, 0, total)?;
        assert_eq!(configuration.len(), total as usize);
        for index in 0..=3 {
            self.get_descriptor(3, index, 255)?;
        }
        self.set_configuration(1)?;
        self.get_descriptor(3, 4, 255)?;
        self.set_interface(1, 1)?;
        // SET_ETHERNET_PACKET_FILTER: directed, multicast and broadcast, as `usbnet_cdc_update_filter` does.
        self.control([0x21, 0x43, 0x0e, 0, 0, 0, 0, 0])?;
        Ok(configuration)
    }

    /// A Mac's order, from the steps visible in AppleUserECM's strings: open the interfaces, select alternate setting 0, parse functional
    /// descriptors, read the MAC string, select the setting with endpoints, then set the filter. [inference: never run against a Mac]
    pub fn enumerate_like_a_mac(&mut self) -> Result<(), HostError> {
        self.reset_bus();
        self.get_descriptor(1, 0, 8)?;
        self.reset_bus();
        self.set_address(4)?;
        self.get_descriptor(1, 0, 18)?;
        // Stalled, as any device with no other speed does.
        assert_eq!(self.get_descriptor(6, 0, 10), Err(HostError::Stall));
        let total = self.get_descriptor(2, 0, 9)?;
        self.get_descriptor(2, 0, u16::from_le_bytes([total[2], total[3]]))?;
        self.set_configuration(1)?;
        self.set_interface(1, 0)?;
        self.get_descriptor(3, 4, 26)?;
        self.set_interface(1, 1)?;
        self.control([0x21, 0x43, 0x1f, 0, 0, 0, 0, 0])?;
        Ok(())
    }

    /// Queues a frame for the host to send, as packets a real host controller would make of it.
    pub fn queue_frame(&mut self, frame: &[u8], ending: Ending) {
        let mut bytes = frame.to_vec();
        if bytes.len() % 512 == 0 && ending == Ending::PadByte {
            bytes.push(0);
        }
        for packet in bytes.chunks(512) {
            self.out_queue.push_back(packet.to_vec());
        }
        if bytes.len() % 512 == 0 {
            self.out_queue.push_back(Vec::new());
        }
    }

    /// Sends what's queued until the device NAKs.
    pub fn pump_out(&mut self) {
        let address = self.address;
        while let Some(packet) = self.out_queue.front() {
            let token = self.fake.borrow_mut().out_token(address, self.net.bulk_out as usize, packet);
            match token {
                Token::Ack => {
                    self.out_queue.pop_front();
                }
                Token::Nak | Token::Silence => return,
                other => panic!("OUT packet answered {other:?}"),
            }
        }
    }

    pub fn send_frame(&mut self, frame: &[u8], ending: Ending) -> Result<(), HostError> {
        self.queue_frame(frame, ending);
        for _ in 0..TURNS {
            self.turn();
            if self.out_queue.is_empty() {
                self.turn();
                return Ok(());
            }
        }
        Err(HostError::Timeout)
    }

    /// One IN packet into the frame being assembled. Some(frame) when a short packet ends it.
    pub fn poll_in(&mut self) -> Option<Vec<u8>> {
        let address = self.address;
        let ep = self.net.bulk_in as usize;
        let token = self.hw().in_token(address, ep);
        match token {
            Token::Data(packet) => {
                let short = packet.len() < 512;
                self.partial.extend_from_slice(&packet);
                short.then(|| std::mem::take(&mut self.partial))
            }
            Token::Nak | Token::Silence => None,
            other => panic!("IN packet answered {other:?}"),
        }
    }

    pub fn receive_frame(&mut self) -> Result<Vec<u8>, HostError> {
        for _ in 0..TURNS {
            self.turn();
            if let Some(frame) = self.poll_in() {
                return Ok(frame);
            }
        }
        Err(HostError::Timeout)
    }

    /// One notification, if the interrupt endpoint has one.
    pub fn poll_notify(&mut self) -> Option<Vec<u8>> {
        let address = self.address;
        let ep = self.net.notify as usize;
        let token = self.hw().in_token(address, ep);
        self.turn();
        match token {
            Token::Data(packet) => Some(packet),
            Token::Nak | Token::Silence => None,
            other => panic!("notification answered {other:?}"),
        }
    }

    pub fn netd_send(&mut self, frame: &[u8]) {
        self.pipe.from_netd.push_back(encode(Packet::Frame(frame)).unwrap());
    }

    /// Everything netd has been sent since last asked.
    pub fn netd_take(&mut self) -> Vec<Got> {
        let packets: Vec<Vec<u8>> = self.pipe.to_netd.drain(..).collect();
        packets
            .iter()
            .map(|packet| {
                assert!(packet.len() <= MAX_PACKET);
                match decode(packet).expect("the driver sent netd an invalid packet") {
                    Packet::Info(info) => Got::Info(info),
                    Packet::Frame(frame) => Got::Frame(frame.to_vec()),
                    Packet::Link(link) => Got::Link(link),
                }
            })
            .collect()
    }

    pub fn netd_frames(&mut self) -> Vec<Vec<u8>> {
        self.netd_take()
            .into_iter()
            .filter_map(|got| match got {
                Got::Frame(frame) => Some(frame),
                _ => None,
            })
            .collect()
    }
}

/// A frame whose every byte depends on its position and a seed, so stale or misplaced bytes show.
pub fn pattern(length: usize, seed: u8) -> Vec<u8> {
    (0..length).map(|at| (at as u8).wrapping_mul(31).wrapping_add(seed).wrapping_add((at >> 8) as u8)).collect()
}
