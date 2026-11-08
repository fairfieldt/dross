//! Finite native two-daemon fixture with a bounded OIPL forwarding process.
use super::{Failure, check, seed, transfer};
use alloc::{collections::VecDeque, vec::Vec};
use dross_rt::{
    Error, Handle,
    bootstrap::{self, Builder},
    deadline::{Deadline, Duration},
    protocol::{
        datagram,
        network::{self, Endpoint, Network, listener_rights as lr, stream_rights as sr},
        resolver::Resolver,
    },
    sys,
};
use oscar_ip_link::{Info, MAX_PACKET, Message, decode, encode};
fn soon() -> Deadline {
    Deadline::from_now(Duration::from_secs(30))
}
fn packet(h: Handle, m: Message<'_>) -> Result<(), Error> {
    let mut b = [0; MAX_PACKET];
    let b = encode(m, &mut b).map_err(|_| Error::InvalidArgs)?;
    sys::channel_write(h, b, &[])
}
fn relay(seed: &mut seed::Seed) -> Result<(), Failure> {
    use dross_abi::event::{PEER_CLOSED, READABLE, WRITABLE};
    let ends = [
        seed.take("left").ok_or(Error::BadHandle)?,
        seed.take("right").ok_or(Error::BadHandle)?,
    ];
    let control = seed.take("control").ok_or(Error::BadHandle)?;
    let q = sys::event_queue_create(4)?;
    let until = sys::after_ms(60000);
    let mut queues: [VecDeque<Vec<u8>>; 2] = [VecDeque::new(), VecDeque::new()];
    for q in &mut queues {
        q.try_reserve_exact(32).map_err(|_| Error::NoMemory)?;
    }
    let mut b = [0; MAX_PACKET];
    loop {
        match sys::channel_read(control.as_handle().as_raw(), &mut b, &mut [], 0) {
            Ok(_) => {
                sys::close(q)?;
                return Ok(());
            }
            Err(Error::ShouldWait | Error::TimedOut) => {}
            Err(e) => return Err(e.into()),
        }
        let mut progress = false;
        for n in 0..2 {
            let h = ends[n].as_handle().as_raw();
            for _ in 0..32 {
                if queues[1 - n].len() == 32 {
                    break;
                }
                match sys::channel_read(h, &mut b, &mut [], 0) {
                    Ok((len, 0)) => {
                        check(
                            matches!(decode(&b[..len]), Ok(Message::Packet { .. })),
                            "relay IP envelopes",
                        )?;
                        queues[1 - n].push_back(b[..len].to_vec());
                        progress = true;
                    }
                    Err(Error::ShouldWait | Error::TimedOut) => break,
                    Err(Error::PeerClosed) => {
                        sys::close(q)?;
                        return Ok(());
                    }
                    _ => return Err(Failure::Check("relay input")),
                }
            }
            while let Some(p) = queues[n].front() {
                match sys::channel_write(h, p, &[]) {
                    Ok(()) => {
                        queues[n].pop_front();
                        progress = true;
                    }
                    Err(Error::ShouldWait) => break,
                    Err(Error::PeerClosed) => return Ok(()),
                    Err(e) => return Err(e.into()),
                }
            }
        }
        if !progress {
            let mut ids = alloc::vec![sys::object_subscribe(
                q,
                control.as_handle().as_raw(),
                READABLE | PEER_CLOSED,
                2
            )?];
            for n in 0..2 {
                let signals = PEER_CLOSED
                    | if queues[1 - n].len() < 32 {
                        READABLE
                    } else {
                        0
                    }
                    | if queues[n].is_empty() { 0 } else { WRITABLE };
                ids.push(sys::object_subscribe(
                    q,
                    ends[n].as_handle().as_raw(),
                    signals,
                    n as u64,
                )?);
            }
            let event = sys::event_queue_wait(q, until);
            for id in ids {
                sys::subscription_cancel(q, id)?;
            }
            event?;
        }
    }
}
struct Peer {
    process: Handle,
    driver: Handle,
    connect: Network,
    listen: Network,
    udp: Network,
    resolver: Resolver,
}
fn start(image: Handle, n: u8, up: bool) -> Result<Peer, Failure> {
    let (driver, link) = sys::channel_create()?;
    packet(
        driver,
        Message::Info(Info {
            mtu: 1280,
            families: 3,
            up,
            generation: 1,
        }),
    )?;
    let (report, ready) = sys::channel_create()?;
    let (cf, c) = sys::channel_create()?;
    let (lf, l) = sys::channel_create()?;
    let (uf, u) = sys::channel_create()?;
    let (rf, r) = sys::channel_create()?;
    let boot = Builder::default()
        .handle("ip-link", link)
        .handle("ready", ready)
        .handle("native/connect", cf)
        .handle("native/listen", lf)
        .handle("native/datagram", uf)
        .handle("native/resolver", rf)
        .value("ip", &alloc::format!("192.0.2.{n}"))
        .value("ip6", &alloc::format!("fd00::{n}"))
        .value("dns-server", "192.0.2.2")
        .value("dns-port", "53053");
    let process = bootstrap::spawn(image, "ip-netd", boot, u64::MAX)?;
    let mut b = [0; 64];
    let (len, nh) = sys::channel_read(report, &mut b, &mut [], sys::after_ms(15000))?;
    check(nh == 0 && &b[..len] == b"ready", "OIPL readiness")?;
    sys::close(report)?;
    let own = |h| unsafe { dross_rt::owned::OwnedHandle::from_raw(h) };
    Ok(Peer {
        process,
        driver,
        connect: Network::new(own(c))?,
        listen: Network::new(own(l))?,
        udp: Network::new(own(u))?,
        resolver: Resolver::new(own(r))?,
    })
}
fn reject_startup(image: Handle) -> Result<(), Failure> {
    // Neither/both capabilities, Packet before Info, and attachments must close readiness.
    for mode in 0..4 {
        let (driver, link) = sys::channel_create()?;
        let (report, ready) = sys::channel_create()?;
        let mut boot = Builder::default()
            .handle("ready", ready)
            .value("ip", "192.0.2.1");
        if mode != 0 {
            boot = boot.handle("ip-link", link);
        } else {
            sys::close(link)?;
        }
        let mut witness = None;
        if mode == 1 {
            let (other, eth) = sys::channel_create()?;
            boot = boot.handle("ethernet", eth);
            witness = Some(other);
        }
        if mode == 2 {
            packet(
                driver,
                Message::Packet {
                    generation: 1,
                    family: 4,
                    bytes: &[],
                },
            )?;
        }
        if mode == 3 {
            let (keep, attachment) = sys::channel_create()?;
            witness = Some(keep);
            let mut out = [0; MAX_PACKET];
            let bytes = encode(
                Message::Info(Info {
                    mtu: 1500,
                    families: 1,
                    up: true,
                    generation: 1,
                }),
                &mut out,
            )
            .unwrap();
            sys::channel_write(driver, bytes, &[attachment])?;
        }
        let process = bootstrap::spawn(image, "ip-reject", boot, u64::MAX)?;
        check(
            sys::process_wait(process, sys::after_ms(5000))? == 1,
            "invalid startup retires worker",
        )?;
        check(
            matches!(
                sys::channel_read(report, &mut [0; 64], &mut [], 0),
                Err(Error::PeerClosed)
            ),
            "invalid startup never publishes readiness",
        )?;
        if let Some(keep) = witness {
            check(
                matches!(
                    sys::channel_read(keep, &mut [0; 64], &mut [], 0),
                    Err(Error::PeerClosed)
                ),
                "startup closes transferred capabilities",
            )?;
            sys::close(keep)?;
        }
        sys::close(driver)?;
        sys::close(report)?;
        sys::close(process)?;
    }
    Ok(())
}

pub fn run(seed: &mut seed::Seed) -> Result<(), Failure> {
    if seed.value("mode") == Some("ip-relay") {
        return relay(seed);
    }
    let image = seed.take("module/unix-netd").ok_or(Error::BadHandle)?;
    reject_startup(image.as_handle().as_raw())?;
    let myself = seed
        .take("module/native-net-test")
        .ok_or(Error::BadHandle)?;
    let mut a = start(image.as_handle().as_raw(), 1, false)?;
    let mut b = start(image.as_handle().as_raw(), 2, true)?;
    let mut local = a.udp.open_datagram(
        Endpoint::v4([127, 0, 0, 1], 0),
        datagram::rights::ALL,
        soon(),
    )?;
    let addr = local.info(soon())?.local.unwrap();
    local.send_to(addr, b"local while down", soon())?;
    check(
        local.receive_wait(64, soon())?.bytes() == b"local while down",
        "down loopback",
    )?;
    packet(
        a.driver,
        Message::Link {
            generation: 2,
            up: true,
        },
    )?;
    packet(
        b.driver,
        Message::Link {
            generation: 2,
            up: true,
        },
    )?;
    let (control, relay_control) = sys::channel_create()?;
    let relay = bootstrap::spawn(
        myself.as_handle().as_raw(),
        "ip-relay",
        Builder::default()
            .value("mode", "ip-relay")
            .handle("control", relay_control)
            .handle("left", sys::dup(a.driver, dross_abi::rights::ALL)?)
            .handle("right", sys::dup(b.driver, dross_abi::rights::ALL)?),
        u64::MAX,
    )?;
    for remote in [
        Endpoint::v4([192, 0, 2, 2], 24000),
        Endpoint::v6(
            [0xfd, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2],
            0,
            24000,
        ),
    ] {
        let mut listener = b.listen.listen_tcp(remote, lr::ALL, sr::ALL, 2, soon())?;
        let mut client = a.connect.connect_tcp(remote, sr::ALL, soon())?;
        let mut server = listener.accept_wait(sr::ALL, soon())?;
        let payload: Vec<u8> = (0..100003).map(|n| (n * 37) as u8).collect();
        transfer(&mut client, &mut server, &payload, soon())?;
        client.shutdown_send(soon())?;
        super::eof(&mut server, soon())?;
        let dest = Endpoint {
            port: 24001,
            ..remote
        };
        let mut recv = b.udp.open_datagram(dest, datagram::rights::ALL, soon())?;
        let bind = match remote.address {
            network::Address::V4(_) => Endpoint::v4([0; 4], 0),
            _ => Endpoint::v6([0; 16], 0, 0),
        };
        let mut send = a.udp.open_datagram(bind, datagram::rights::ALL, soon())?;
        send.send_to(dest, b"binary\0\xffpacket", soon())?;
        let p = recv.receive_wait(5, soon())?;
        check(
            p.bytes() == b"binar"
                && p.metadata().truncated
                && p.metadata().interface == 1
                && p.metadata().local == dest,
            "OIPL UDP metadata",
        )?;
        send.send_to(dest, &[], soon())?;
        check(
            recv.receive_wait(0, soon())?.metadata().original_len == 0,
            "OIPL empty UDP",
        )?;
    }
    super::extended::dns_tests(
        &mut b.udp,
        &mut b.listen,
        &mut a.resolver,
        Endpoint::v4([192, 0, 2, 2], 53053),
        soon(),
    )?;
    sys::channel_write(control, b"stop", &[])?;
    check(
        sys::process_wait(relay, sys::after_ms(5000))? == 0,
        "bounded relay teardown",
    )?;
    sys::close(control)?;
    let mut pending = a.connect.begin_connect(
        Endpoint::v4([192, 0, 2, 2], 25002),
        sr::ALL,
        Deadline::from_now(Duration::from_millis(100)),
    )?;
    let mut flood = a
        .udp
        .open_datagram(Endpoint::v4([0; 4], 0), datagram::rights::ALL, soon())?;
    for _ in 0..400 {
        match flood.send_to(Endpoint::v4([192, 0, 2, 2], 25001), b"pressure", soon()) {
            Ok(_) => {}
            Err(network::NetworkError::WouldBlock) => break,
            Err(e) => return Err(e.into()),
        }
    }
    check(
        matches!(
            pending.wait_connected(soon()),
            Err(network::NetworkError::TimedOut)
        ),
        "connect timer dispatch under output pressure",
    )?;
    packet(
        a.driver,
        Message::Link {
            generation: 3,
            up: false,
        },
    )?;
    local.send_to(addr, b"after down", soon())?;
    check(
        local.receive_wait(64, soon())?.bytes() == b"after down",
        "loopback survives Link",
    )?;
    // Drain already-submitted old packets as a real driver must, retaining no old work.
    let mut wire = [0; MAX_PACKET];
    let mut count = 0;
    while let Ok((n, 0)) = sys::channel_read(a.driver, &mut wire, &mut [], 0) {
        check(
            matches!(
                decode(&wire[..n]),
                Ok(Message::Packet { generation: 2, .. })
            ),
            "old TX generation",
        )?;
        count += 1;
    }
    check(
        count == dross_abi::CHANNEL_DEPTH,
        "full channel under pressure",
    )?;
    packet(
        a.driver,
        Message::Link {
            generation: 4,
            up: true,
        },
    )?;
    // A stale malformed packet is dropped before core ingress; it must not kill local service.
    packet(
        a.driver,
        Message::Packet {
            generation: 2,
            family: 4,
            bytes: b"old",
        },
    )?;
    local.send_to(addr, b"after up", soon())?;
    check(
        local.receive_wait(64, soon())?.bytes() == b"after up",
        "stale RX rejected across generation",
    )?;
    match sys::channel_read(a.driver, &mut wire, &mut [], 0) {
        Err(Error::ShouldWait | Error::TimedOut) => {}
        _ => return Err(Failure::Check("no stale queued TX replay")),
    }
    packet(
        a.driver,
        Message::Link {
            generation: 4,
            up: true,
        },
    )?;
    check(
        sys::process_wait(a.process, sys::after_ms(5000))? == 1,
        "protocol failure retires worker",
    )?;
    sys::close(a.driver)?;
    sys::close(b.driver)?;
    check(
        sys::process_wait(b.process, sys::after_ms(5000))? == 1,
        "peer closure retires worker",
    )?;
    sys::log("native-net-test: OIPL ALL PASSED");
    Ok(())
}
