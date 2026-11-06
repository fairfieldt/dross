#![no_std]
#![no_main]
extern crate alloc;
use alloc::{collections::VecDeque, vec::Vec};
use dross_rt::{Error, Handle, bootstrap::Bootstrap, deadline::Duration, println, sys, thread};
use oscar_ethernet::{Info, MAX_PACKET, Packet, decode, encode};
use rv_net::{
    Gem, Hardware, diagnostic,
    native::{Native, parse_mac, read_bootstrap},
};
/// Frames waiting for a channel or for the ring, each way.
const QUEUE: usize = 64;
const RX_BATCH: usize = 64;
dross_rt::main!(main);
fn main(channel: Handle) -> i32 {
    let (boot, system) = read_bootstrap(channel).expect("GEM bootstrap");
    let code = run_boot(&boot);
    if code == 0 {
        println!("rv-net: native controller and DMA reclamation PASS");
    }
    if let Some(system) = system {
        sys::system_exit(system, code as u64);
    }
    code
}
fn run_boot(boot: &Bootstrap) -> i32 {
    let hw = Native::map(boot).expect("GEM MMIO grants");
    let mut gem = Gem::probe(
        hw,
        boot.value_u64("gem-pclk-hz").expect("validated GEM clock"),
        boot.value("mac").and_then(parse_mac),
    )
    .expect("GEM/PHY identity");
    println!(
        "rv-net: module={:08x} design={:08x} phy={:08x} mac={:02x?}",
        gem.identity.module, gem.identity.design, gem.identity.phy, gem.identity.mac
    );
    let link_end = sys::after_ms(5000);
    loop {
        gem.update_link().expect("MDIO link status");
        if gem.negotiated.link.up || sys::clock() >= link_end {
            break;
        }
        thread::sleep(Duration::from_nanos(100_000_000));
    }
    println!(
        "rv-net: link up={} mbps={} full={} management={:08x}",
        gem.negotiated.link.up,
        gem.negotiated.link.mbps,
        gem.negotiated.full_duplex,
        gem.hardware().management_status()
    );
    if let Err(e) = gem.hardware_mut().allocate(boot) {
        println!("rv-net: DMA not enabled: {e:?}");
        return 2;
    }
    let result = run(&mut gem, boot);
    if result.is_err() {
        println!(
            "rv-net: at stop ncr={:x} ncfgr={:x} nsr={:x} tsr={:x} rsr={:x} isr={:x} tbqp={:x} rbqp={:x}",
            gem.hardware().read(rv_net::reg::NCR),
            gem.hardware().read(rv_net::reg::NCFGR),
            gem.hardware().read(rv_net::reg::NSR),
            gem.hardware().read(rv_net::reg::TSR),
            gem.hardware().read(rv_net::reg::RSR),
            gem.hardware().read(rv_net::reg::ISR),
            gem.hardware().read(rv_net::reg::TBQP),
            gem.hardware().read(rv_net::reg::RBQP),
        );
        let (head, tail, count) = gem.tx_positions();
        println!(
            "rv-net: tx head={head} tail={tail} count={count} tail-ctrl={:x} since-ms={} base={:x}",
            gem.hardware().load(rv_net::TX_DESC + tail * 8 + 4),
            0,
            gem.hardware().physical(),
        );
    }
    let (resource, overrun) = (
        gem.hardware().read(rv_net::reg::RX_RESOURCE_ERRORS),
        gem.hardware().read(rv_net::reg::RX_OVERRUNS),
    );
    if let Err(e) = gem.stop() {
        println!("rv-net: halt failed {e:?}; DMA pin retained");
        return 3;
    }
    gem.hardware_mut()
        .reclaim_after_stop()
        .expect("DMA reclaim after halt");
    println!(
        "rv-net: stopped tx={} rx={} dropped={} rx-no-descriptor={resource} rx-overrun={overrun}",
        gem.transmitted, gem.received, gem.dropped
    );
    match result {
        Ok(()) => 0,
        Err(e) => {
            println!("rv-net: stopped after {e:?}");
            1
        }
    }
}
const STATS_MS: u64 = 5000;
/// Counters the hardware keeps, which clear when read.
fn stats(gem: &Gem<Native>) {
    let hw = gem.hardware();
    println!(
        "rv-net: tx={} rx={} no-descriptor={} overrun={} pause-rx={} pause-tx={} tsr={:x} rsr={:x} queued={}",
        gem.transmitted,
        gem.received,
        hw.read(rv_net::reg::RX_RESOURCE_ERRORS),
        hw.read(rv_net::reg::RX_OVERRUNS),
        hw.read(0x164),
        hw.read(0x114),
        hw.read(rv_net::reg::TSR),
        hw.read(rv_net::reg::RSR),
        gem.pending_transmit(),
    );
}
/// What the driver sleeps on: its interrupt and its channel.
struct Wake {
    queue: Handle,
    notification: Handle,
    irq: Handle,
    /// The interrupt fired and hasn't been acknowledged. The kernel keeps it masked until it is.
    fired: bool,
    rearm: [u64; 2],
    rearming: usize,
}
impl Wake {
    fn new(boot: &Bootstrap, channel: Option<Handle>) -> Result<Self, Error> {
        let resource = boot.handle("resource/gem-irq").ok_or(Error::NotFound)?;
        let source = boot.value_u64("gem-irq").ok_or(Error::InvalidArgs)? as u32;
        let queue = sys::event_queue_create(4)?;
        let notification = sys::notify_create()?;
        let irq = sys::irq_bind(resource, source, notification, 1, 0)?;
        sys::object_subscribe(queue, notification, dross_abi::event::PENDING, 1)?;
        if let Some(channel) = channel {
            use dross_abi::event::{PEER_CLOSED, READABLE};
            sys::object_subscribe(queue, channel, READABLE | PEER_CLOSED, 2)?;
        }
        Ok(Self { queue, notification, irq, fired: false, rearm: [0; 2], rearming: 0 })
    }
    /// The rings have been emptied since the last `reap`, so an interrupt from here on is for something new.
    fn wait(&mut self, deadline: u64) -> Result<(), Error> {
        if self.fired {
            self.fired = false;
            let _ = sys::notify_wait(self.notification, 0);
            sys::irq_ack(self.irq)?;
        }
        let mut events = [dross_abi::event::Event::default(); 2];
        match sys::event_wait(self.queue, &self.rearm[..self.rearming], &mut events, deadline) {
            Ok(count) => {
                self.rearming = count;
                for (slot, event) in self.rearm.iter_mut().zip(&events[..count]) {
                    *slot = event.subscription;
                    self.fired |= event.key == 1;
                }
                Ok(())
            }
            Err(Error::TimedOut) => {
                self.rearming = 0;
                Ok(())
            }
            Err(e) => Err(e),
        }
    }
}
impl Drop for Wake {
    fn drop(&mut self) {
        let _ = sys::close(self.irq);
        let _ = sys::close(self.notification);
        let _ = sys::close(self.queue);
    }
}
fn run(gem: &mut Gem<Native>, boot: &Bootstrap) -> Result<(), rv_net::Error> {
    let endpoint = boot.handle("ethernet");
    let ip = boot.value("ipv4").and_then(diagnostic::parse_ipv4);
    let peer = boot.value("peer-ipv4").and_then(diagnostic::parse_ipv4);
    let until = boot
        .value_u64("run-ms")
        .map(|ms| sys::clock().saturating_add(ms.saturating_mul(1_000_000)))
        .unwrap_or_else(|| {
            if endpoint.is_some() {
                u64::MAX
            } else {
                sys::after_ms(10_000)
            }
        });
    let mut wake = Wake::new(boot, endpoint).map_err(|_| rv_net::Error::DmaFault)?;
    let mut outgoing: VecDeque<Vec<u8>> = VecDeque::new();
    let mut received: VecDeque<Vec<u8>> = VecDeque::new();
    let info = encode(Packet::Info(Info {
        mac: gem.identity.mac,
        mtu: 1500,
        link: gem.negotiated.link,
    }))
    .unwrap();
    if endpoint.is_some() {
        received.push_back(info)
    }
    let mut buffer = [0; MAX_PACKET];
    let mut frame = [0; 1514];
    let mut next_link = 0;
    let mut next_stats = sys::after_ms(STATS_MS);
    let mut announcement = ip
        .zip(peer)
        .map(|(ip, peer)| diagnostic::arp_request(gem.identity.mac, ip, peer));
    while sys::clock() < until {
        // Info is delivered even while the physical cable is disconnected.
        if let Some(channel) = endpoint {
            while let Some(packet) = received.front() {
                match sys::channel_write(channel, packet, &[]) {
                    Ok(()) => {
                        received.pop_front();
                    }
                    Err(Error::ShouldWait) => break,
                    Err(Error::PeerClosed) => return Ok(()),
                    Err(_) => return Err(rv_net::Error::DmaFault),
                }
            }
        }
        if sys::clock() >= next_stats {
            next_stats = sys::after_ms(STATS_MS);
            stats(gem);
        }
        if sys::clock() >= next_link {
            let changed = gem.update_link()?;
            next_link = sys::after_ms(250);
            if changed && endpoint.is_some() {
                if received.len() == QUEUE {
                    received.pop_back();
                }
                received.push_back(encode(Packet::Link(gem.negotiated.link)).unwrap());
            }
        }
        if gem.negotiated.link.up && !gem.running() {
            gem.start()?;
        }
        if !gem.negotiated.link.up {
            outgoing.clear();
        }
        if let Some(channel) = endpoint {
            for _ in 0..QUEUE {
                if outgoing.len() == QUEUE {
                    break;
                }
                match sys::channel_read(channel, &mut buffer, &mut [], 0) {
                    Ok((n, 0)) => {
                        if let Ok(Packet::Frame(f)) = decode(&buffer[..n]) {
                            if gem.negotiated.link.up {
                                outgoing.push_back(f.to_vec());
                            }
                        }
                    }
                    Ok(_) => {}
                    Err(Error::TimedOut | Error::ShouldWait) => break,
                    Err(Error::PeerClosed) => return Ok(()),
                    Err(_) => return Err(rv_net::Error::DmaFault),
                }
            }
        }
        if !gem.running() {
            thread::sleep(Duration::from_nanos(10_000_000));
            continue;
        }
        if let Some(arp) = announcement.take() {
            gem.send(&arp)?;
        }
        gem.reap()?;
        let mut moved = false;
        for _ in 0..RX_BATCH {
            if endpoint.is_some() && received.len() == QUEUE {
                break;
            }
            let Some(n) = gem.receive(&mut frame)? else {
                break;
            };
            moved = true;
            if endpoint.is_some() {
                received.push_back(encode(Packet::Frame(&frame[..n])).unwrap());
            } else if let Some(ip) = ip {
                if let Some(n) = diagnostic::reply(&mut frame[..n], gem.identity.mac, ip) {
                    if outgoing.len() < QUEUE {
                        outgoing.push_back(frame[..n].to_vec());
                    }
                }
            }
        }
        while let Some(frame) = outgoing.front() {
            match gem.send(frame) {
                Ok(()) => {
                    outgoing.pop_front();
                    moved = true;
                }
                Err(rv_net::Error::QueueFull) => break,
                Err(e) => return Err(e),
            }
        }
        if moved {
            sys::yield_now();
        } else {
            // Queues that are waiting on something else get looked at again soon. The ring has interrupts.
            let soon = !received.is_empty() || !outgoing.is_empty() || gem.pending_transmit() != 0;
            let deadline = if soon { sys::after_ms(1) } else { next_link };
            wake.wait(deadline.min(until)).map_err(|_| rv_net::Error::DmaFault)?;
        }
    }
    // Bounded completion before halt makes a diagnostic TX count meaningful.
    let end = sys::after_ms(250);
    while gem.pending_transmit() != 0 {
        gem.reap()?;
        if sys::clock() >= end {
            return Err(rv_net::Error::Timeout);
        }
        thread::sleep(Duration::from_nanos(1_000_000));
    }
    Ok(())
}
