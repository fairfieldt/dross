//! Native Ethernet acceptance client: ARP and exact ICMP echoes via OETH.
//! Defaults to QEMU's network; hardware tests supply address and gateway bootstrap values.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::{vec, vec::Vec};
use dross_rt::{Handle, bootstrap::Bootstrap, println, sys};
use oscar_ethernet::{MAX_PACKET, Packet, decode, encode};
dross_rt::main!(main);

fn receive(ch: Handle, end: u64) -> Vec<u8> {
    try_receive(ch, end).expect("Ethernet receive deadline")
}

fn try_receive(ch: Handle, end: u64) -> Result<Vec<u8>, dross_rt::Error> {
    let mut b = [0u8; MAX_PACKET];
    let mut handles = [Handle(0); 64];
    let (n, nh) = sys::channel_read(ch, &mut b, &mut handles, end)?;
    assert_eq!(nh, 0);
    Ok(b[..n].to_vec())
}

fn send(ch: Handle, frame: &[u8]) {
    sys::channel_write(ch, &encode(Packet::Frame(frame)).unwrap(), &[]).expect("Ethernet transmit");
}

fn checksum(bytes: &[u8]) -> u16 {
    let mut sum = 0u32;
    for c in bytes.chunks(2) {
        sum += u16::from_be_bytes([c[0], *c.get(1).unwrap_or(&0)]) as u32;
    }
    while sum >> 16 != 0 {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    !(sum as u16)
}

/// An ICMP echo request to `router`, `size` bytes on the wire, numbered `sequence`.
fn echo(mac: &[u8; 6], router_mac: &[u8; 6], our_ip: &[u8; 4], router_ip: &[u8; 4], sequence: usize, size: usize) -> alloc::vec::Vec<u8> {
    let (mac, router_mac, our_ip, router_ip) = (*mac, *router_mac, *our_ip, *router_ip);
    let mut frame = vec![0u8; size];
        frame[..6].copy_from_slice(&router_mac);
        frame[6..12].copy_from_slice(&mac);
        frame[12..14].copy_from_slice(&[8, 0]);
        let ip = &mut frame[14..34];
        ip[0] = 0x45;
        ip[2..4].copy_from_slice(&((size - 14) as u16).to_be_bytes());
        ip[8] = 64;
        ip[9] = 1;
        ip[12..16].copy_from_slice(&our_ip);
        ip[16..20].copy_from_slice(&router_ip);
        let sum = checksum(ip);
        ip[10..12].copy_from_slice(&sum.to_be_bytes());
        let icmp = &mut frame[34..];
        icmp[0] = 8;
        icmp[4..6].copy_from_slice(&[0x44, 0x45]);
        icmp[6..8].copy_from_slice(&(sequence as u16).to_be_bytes());
        for (i, c) in icmp[8..].iter_mut().enumerate() {
            *c = (i * 17 + sequence) as u8;
        }
        let sum = checksum(icmp);
        icmp[2..4].copy_from_slice(&sum.to_be_bytes());
    frame
}

/// The echo reply that answers `request`, if `packet` is one.
fn answers(packet: &[u8], request: &[u8], our_ip: &[u8; 4], router_ip: &[u8; 4]) -> bool {
    let Ok(Packet::Frame(f)) = decode(packet) else { return false; };
    if f.len() < 42 || f[12..14] != [8, 0] || f[23] != 1 || f[26..30] != *router_ip || f[30..34] != *our_ip {
        return false;
    }
    let hlen = (f[14] & 15) as usize * 4;
    let total = u16::from_be_bytes([f[16], f[17]]) as usize;
    if hlen < 20 || total < hlen + 8 || f.len() < 14 + total {
        return false;
    }
    let reply = &f[14 + hlen..14 + total];
    if reply[0] != 0 || reply[4..8] != request[38..42] {
        return false;
    }
    assert_eq!(checksum(&f[14..14 + hlen]), 0);
    assert_eq!(checksum(reply), 0);
    assert_eq!(&reply[4..], &request[38..]);
    true
}

fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).unwrap();
    let our_ip = b.value("address").unwrap_or("10.0.2.15")
        .parse::<core::net::Ipv4Addr>().expect("test IPv4 address").octets();
    let router_ip = b.value("gateway").unwrap_or("10.0.2.2")
        .parse::<core::net::Ipv4Addr>().expect("test IPv4 gateway").octets();
    let ch = b.handle("ethernet").unwrap();
    let initial = receive(ch, sys::after_ms(30_000));
    let Ok(Packet::Info(info)) = decode(&initial) else {
        panic!("Info must be first");
    };
    let mut up = info.link.up;
    let end = sys::after_ms(10_000);
    while !up {
        let packet = receive(ch, end);
        if let Ok(Packet::Link(link)) = decode(&packet) {
            up = link.up;
        }
    }
    println!("CDC-ECM: Info and link notification passed");
    let mac = info.mac;
    let mut arp = [0u8; 60];
    arp[..6].fill(0xff);
    arp[6..12].copy_from_slice(&mac);
    arp[12..22].copy_from_slice(&[8, 6, 0, 1, 8, 0, 6, 4, 0, 1]);
    arp[22..28].copy_from_slice(&mac);
    arp[28..32].copy_from_slice(&our_ip);
    arp[38..42].copy_from_slice(&router_ip);
    let mut router_mac = None;
    for _ in 0..30 {
        send(ch, &arp);
        let end = sys::after_ms(1000);
        loop {
            let packet = match try_receive(ch, end) {
                Ok(packet) => packet,
                Err(dross_rt::Error::TimedOut) => break,
                Err(error) => panic!("ARP receive: {error:?}"),
            };
            let Ok(Packet::Frame(f)) = decode(&packet) else { continue; };
            if f.len() >= 42
                && f[12..14] == [8, 6]
                && f[20..22] == [0, 2]
                && f[28..32] == router_ip
                && f[38..42] == our_ip
            {
                router_mac = Some(<[u8; 6]>::try_from(&f[22..28]).unwrap());
                break;
            }
        }
        if router_mac.is_some() { break; }
    }
    let router_mac = router_mac.expect("ARP reply after 30 attempts");
    println!("CDC-ECM: ARP round trip passed");
    for (sequence, size) in [60usize, 64, 128, 512, 1024, 1514].into_iter().enumerate() {
        let frame = echo(&mac, &router_mac, &our_ip, &router_ip, sequence, size);
        send(ch, &frame);
        let end = sys::after_ms(5000);
        while !answers(&receive(ch, end), &frame, &our_ip, &router_ip) {}
        println!("CDC-ECM: {size}-byte echo passed");
    }
    // Many frames in flight at once, as a download makes them: every request leaves before any reply is read.
    let burst: alloc::vec::Vec<_> = (0..48).map(|n| echo(&mac, &router_mac, &our_ip, &router_ip, 100 + n, 1514)).collect();
    let started = sys::clock();
    for frame in &burst { send(ch, frame); }
    let mut missing: alloc::vec::Vec<_> = burst.iter().collect();
    let end = sys::after_ms(5000);
    while !missing.is_empty() {
        let packet = receive(ch, end);
        missing.retain(|frame| !answers(&packet, frame, &our_ip, &router_ip));
    }
    println!("CDC-ECM: burst of {} echoes passed in {} ms", burst.len(), (sys::clock() - started) / 1_000_000);
    // The same burst while a disk on the same controller is read without a pause: the network must keep moving
    // while each disk command is in flight, not wait for it.
    if let Some(disk) = b.handle("disk") {
        let mut reply = [0u8; 32];
        let mut window = [Handle(0); 1];
        sys::channel_write(disk, &[0], &[]).expect("disk info");
        let (n, _) = sys::channel_read(disk, &mut reply, &mut window, sys::after_ms(10_000)).expect("disk info reply");
        assert!(n >= 20 && i64::from_le_bytes(reply[..8].try_into().unwrap()) == 0, "disk info");
        let block = u32::from_le_bytes(reply[8..12].try_into().unwrap()) as u64;
        let count = ((1u64 << 20) / block) as u32;
        static STOP: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
        static READS: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
        let reader = dross_rt::thread::spawn_joinable(0, move || {
            while !STOP.load(core::sync::atomic::Ordering::Relaxed) {
                let mut request = [0u8; 13];
                request[0] = 1;
                request[9..13].copy_from_slice(&count.to_le_bytes());
                sys::channel_write(disk, &request, &[]).expect("disk read");
                let mut status = [0u8; 8];
                sys::channel_read(disk, &mut status, &mut [], sys::after_ms(30_000)).expect("disk read reply");
                assert_eq!(i64::from_le_bytes(status), 0, "disk read");
                READS.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
            }
        }).expect("disk reader");
        while READS.load(core::sync::atomic::Ordering::Relaxed) < 2 { dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(1)); }
        let burst: alloc::vec::Vec<_> = (0..48).map(|n| echo(&mac, &router_mac, &our_ip, &router_ip, 200 + n, 1514)).collect();
        let (started, before) = (sys::clock(), READS.load(core::sync::atomic::Ordering::Relaxed));
        for frame in &burst { send(ch, frame); }
        let mut missing: alloc::vec::Vec<_> = burst.iter().collect();
        let end = sys::after_ms(5000);
        while !missing.is_empty() {
            let packet = receive(ch, end);
            missing.retain(|frame| !answers(&packet, frame, &our_ip, &router_ip));
        }
        let (took, reads) = (sys::clock() - started, READS.load(core::sync::atomic::Ordering::Relaxed) - before);
        STOP.store(true, core::sync::atomic::Ordering::Relaxed);
        reader.join().expect("disk reader exit");
        println!("CDC-ECM: burst of {} echoes during {reads} 1 MiB disk reads passed in {} ms", burst.len(), took / 1_000_000);
    }
    0
}
