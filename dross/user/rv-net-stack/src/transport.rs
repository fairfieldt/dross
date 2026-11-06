use alloc::{collections::VecDeque, vec::Vec};
use dross_rt::{Error, Handle, deadline::Duration, println, sys, thread};
use oscar_ethernet::{Info, MAX_PACKET, Packet, decode, encode};
use rv_net::{
    dhcp::{self, Message, Reply},
    diagnostic,
};
// OETH is also a direct dependency: this module owns only channel capabilities.
pub fn send(channel: Handle, packet: Packet<'_>, until: u64) -> Result<(), Error> {
    let bytes = encode(packet).map_err(|_| Error::InvalidArgs)?;
    loop {
        match sys::channel_write(channel, &bytes, &[]) {
            Ok(()) => return Ok(()),
            Err(Error::ShouldWait) if sys::clock() < until => {
                thread::sleep(Duration::from_millis(1))
            }
            Err(e) => return Err(e),
        }
    }
}
fn read(channel: Handle) -> Result<Option<Vec<u8>>, Error> {
    let mut bytes = [0; MAX_PACKET];
    match sys::channel_read(channel, &mut bytes, &mut [], 0) {
        Ok((n, 0)) => {
            decode(&bytes[..n]).map_err(|_| Error::InvalidArgs)?;
            Ok(Some(bytes[..n].to_vec()))
        }
        Ok(_) => Err(Error::InvalidArgs),
        Err(Error::ShouldWait | Error::TimedOut) => Ok(None),
        Err(e) => Err(e),
    }
}
pub fn info(channel: Handle) -> Result<Info, Error> {
    let end = sys::after_ms(15000);
    loop {
        if let Some(bytes) = read(channel)? {
            return match decode(&bytes).unwrap() {
                Packet::Info(info) => Ok(info),
                _ => Err(Error::InvalidArgs),
            };
        }
        if sys::clock() >= end {
            return Err(Error::TimedOut);
        }
        thread::sleep(Duration::from_millis(1));
    }
}
pub struct Address {
    pub ip: [u8; 4],
    pub prefix: u8,
    pub gateway: Option<[u8; 4]>,
}
fn next_dhcp(channel: Handle, info: &mut Info, xid: u32) -> Result<Option<Reply>, Error> {
    let Some(bytes) = read(channel)? else {
        return Ok(None);
    };
    match decode(&bytes).unwrap() {
        Packet::Frame(frame) => Ok(dhcp::parse(frame, info.mac, xid).ok().flatten()),
        Packet::Link(link) => {
            info.link = link;
            Ok(None)
        }
        Packet::Info(_) => Err(Error::InvalidArgs),
    }
}
pub fn lease(channel: Handle, info: &mut Info) -> Result<Address, Error> {
    let began = sys::clock();
    let mut transaction=[0;4];
    sys::random(&mut transaction)?;
    let xid=u32::from_be_bytes(transaction);
    let mut offer = None;
    for _ in 0..4 {
        let request = dhcp::request(
            info.mac,
            xid,
            Message::Discover,
            None,
            ((sys::clock() - began) / 1_000_000_000) as u16,
        )
        .map_err(|_| Error::InvalidArgs)?;
        send(channel, Packet::Frame(&request), sys::after_ms(1000))?;
        let end = sys::after_ms(2000);
        while sys::clock() < end {
            if let Some(reply) = next_dhcp(channel, info, xid)? {
                if reply.message == Message::Offer {
                    offer = Some(reply);
                    break;
                }
            }
            thread::sleep(Duration::from_millis(1));
        }
        if offer.is_some() {
            break;
        }
    }
    let offer = offer.ok_or(Error::TimedOut)?;
    let mut ack = None;
    for _ in 0..4 {
        let request = dhcp::request(
            info.mac,
            xid,
            Message::Request,
            Some(offer),
            ((sys::clock() - began) / 1_000_000_000) as u16,
        )
        .map_err(|_| Error::InvalidArgs)?;
        send(channel, Packet::Frame(&request), sys::after_ms(1000))?;
        let end = sys::after_ms(2000);
        while sys::clock() < end {
            if let Some(reply) = next_dhcp(channel, info, xid)? {
                if reply.server == offer.server {
                    if reply.message == Message::Nak {
                        return Err(Error::AccessDenied);
                    }
                    if reply.message == Message::Ack && reply.address == offer.address {
                        ack = Some(reply);
                        break;
                    }
                }
            }
            thread::sleep(Duration::from_millis(1));
        }
        if ack.is_some() {
            break;
        }
    }
    let ack = ack.ok_or(Error::TimedOut)?;
    let mask = ack.mask.or(offer.mask).ok_or(Error::InvalidArgs)?;
    let seconds = ack
        .lease_seconds
        .or(offer.lease_seconds)
        .ok_or(Error::InvalidArgs)?;
    // This test must finish before lease expiry; renewal belongs to a persistent
    // address manager, not the kernel or the Ethernet controller driver.
    if seconds < 90 {
        return Err(Error::OutOfRange);
    }
    let probe = diagnostic::arp_request(info.mac, [0; 4], ack.address);
    send(channel, Packet::Frame(&probe), sys::after_ms(1000))?;
    let end = sys::after_ms(1000);
    while sys::clock() < end {
        if let Some(bytes) = read(channel)? {
            match decode(&bytes).unwrap() {
                Packet::Link(link) => info.link = link,
                Packet::Frame(frame) => {
                    if frame.len() >= 42 && frame[12..22] == [8, 6, 0, 1, 8, 0, 6, 4, 0, 1]
                        || frame.len() >= 42 && frame[12..22] == [8, 6, 0, 1, 8, 0, 6, 4, 0, 2]
                    {
                        if frame[22..28] != info.mac
                            && (frame[28..32] == ack.address
                                || frame[28..32] == [0; 4] && frame[38..42] == ack.address)
                        {
                            let decline =
                                dhcp::request(info.mac, xid, Message::Decline, Some(ack), 0)
                                    .map_err(|_| Error::InvalidArgs)?;
                            send(channel, Packet::Frame(&decline), sys::after_ms(1000))?;
                            return Err(Error::Busy);
                        }
                    }
                }
                Packet::Info(_) => return Err(Error::InvalidArgs),
            }
        }
        thread::sleep(Duration::from_millis(1));
    }
    println!(
        "rv-net-stack: DHCP lease {:?}/{} server {:?} seconds={}",
        ack.address,
        dhcp::prefix(mask).unwrap(),
        ack.server,
        seconds
    );
    Ok(Address {
        ip: ack.address,
        prefix: dhcp::prefix(mask).map_err(|_| Error::InvalidArgs)?,
        gateway: ack.router.or(offer.router),
    })
}
/// Capability-only bridge: at most 32 buffered datagrams per direction, no DMA.
pub struct Bridge {
    driver: Handle,
    stack: Handle,
    to_driver: VecDeque<Vec<u8>>,
    to_stack: VecDeque<Vec<u8>>,
}
impl Bridge {
    pub fn new(driver: Handle, stack: Handle, info: Info) -> Self {
        let mut to_stack = VecDeque::new();
        to_stack.push_back(encode(Packet::Info(info)).unwrap());
        Self {
            driver,
            stack,
            to_driver: VecDeque::new(),
            to_stack,
        }
    }
    pub fn poll(&mut self) -> Result<(), Error> {
        flush(self.driver, &mut self.to_driver)?;
        flush(self.stack, &mut self.to_stack)?;
        for _ in 0..32 {
            if self.to_stack.len() == 32 {
                break;
            }
            let Some(bytes) = read(self.driver)? else {
                break;
            };
            self.to_stack.push_back(bytes);
        }
        for _ in 0..32 {
            if self.to_driver.len() == 32 {
                break;
            }
            let Some(bytes) = read(self.stack)? else {
                break;
            };
            if !matches!(decode(&bytes), Ok(Packet::Frame(_))) {
                return Err(Error::InvalidArgs);
            }
            self.to_driver.push_back(bytes);
        }
        flush(self.driver, &mut self.to_driver)?;
        flush(self.stack, &mut self.to_stack)?;
        Ok(())
    }
}
fn flush(channel: Handle, queue: &mut VecDeque<Vec<u8>>) -> Result<(), Error> {
    while let Some(packet) = queue.front() {
        match sys::channel_write(channel, packet, &[]) {
            Ok(()) => {
                queue.pop_front();
            }
            Err(Error::ShouldWait) => break,
            Err(e) => return Err(e),
        }
    }
    Ok(())
}
impl Drop for Bridge {
    fn drop(&mut self) {
        let _ = sys::close(self.driver);
        let _ = sys::close(self.stack);
    }
}
