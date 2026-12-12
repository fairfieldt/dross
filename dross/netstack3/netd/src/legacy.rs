//! Private ONET v1 adapter. Linux errno and sockaddr layouts stay here; the
//! engine and native network protocol do not depend on them.
use crate::service::{Connection, Daemon, MAX_CONNECTIONS, Phase, Role, message_with_space};
use dross_rt::{
    Error,
    owned::{Channel, Message},
    sys,
};
use oscar_netstack3_engine::{Endpoint, Error as NetError, Family, IpEndpoint, Shutdown, TcpInfo};
const MAX_IO: usize = 60 * 1024;
pub fn errno(error: NetError) -> i64 {
    match error {
        NetError::WouldBlock => 11,
        NetError::Invalid | NetError::WrongState => 22,
        NetError::AddressInUse => 98,
        NetError::AddressUnavailable => 99,
        NetError::NoRoute => 101,
        NetError::Refused => 111,
        NetError::Reset => 104,
        NetError::TimedOut => 110,
        NetError::NoResources => 105,
        NetError::NotConnected => 107,
        NetError::BrokenPipe => 32,
        NetError::BadSocket => 9,
        NetError::PermissionDenied => 13,
        NetError::MessageTooLarge => 90,
        NetError::Unsupported => 95,
    }
}
fn endpoint(b: &[u8]) -> Result<Endpoint, NetError> {
    if b.len() != 16 || b[..2] != [2, 0] {
        return Err(NetError::Invalid);
    }
    Ok(Endpoint {
        address: b[4..8].try_into().unwrap(),
        port: u16::from_be_bytes([b[2], b[3]]),
    })
}
fn sockaddr(e: Endpoint) -> [u8; 16] {
    let mut b = [0; 16];
    b[0] = 2;
    b[2..4].copy_from_slice(&e.port.to_be_bytes());
    b[4..8].copy_from_slice(&e.address);
    b
}
/// Opcode 18's reply body, little endian; ONET.md has the layout.
const TCP_INFO_BYTES: usize = 56;
fn tcp_info_record(info: &TcpInfo) -> [u8; TCP_INFO_BYTES] {
    let mut b = [0; TCP_INFO_BYTES];
    b[0] = info.state;
    b[1] = info.ca_state;
    for (at, value) in [
        (4, info.rto_us),
        (8, info.rtt_us),
        (12, info.rttvar_us),
        (16, info.snd_mss),
        (20, info.rcv_mss),
        (24, info.snd_cwnd),
        (28, info.snd_ssthresh),
    ] {
        b[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }
    for (at, value) in [(32, info.retransmits), (40, info.segs_out), (48, info.segs_in)] {
        b[at..at + 8].copy_from_slice(&value.to_le_bytes());
    }
    b
}
fn output(value: u64, body: &[u8]) -> Result<Message, Error> {
    let mut m = message_with_space(8 + body.len())?;
    m.bytes_mut()[..8].copy_from_slice(&(value as i64).to_le_bytes());
    m.bytes_mut()[8..].copy_from_slice(body);
    Ok(m)
}
pub fn admit(d: &mut Daemon, mut m: Message) -> Result<(), Error> {
    if m.handle_count() == 1 && m.bytes().starts_with(b"ONET\x04\0\0\0") {
        return crate::links::admit_tun(d, m);
    }
    if m.handle_count() == 1 && m.bytes() == b"ONET\x05\0\0\0" {
        return crate::links::admit_config(d, m);
    }
    let kind = match m.bytes() {
        b"ONET\x01\0\0\0" => Phase::New,
        b"ONET\x02\0\0\0" => Phase::DatagramNew,
        b"ONET\x03\0\0\0" => Phase::EchoNew,
        _ => return Ok(()),
    };
    if m.handle_count() != 1 {
        return Ok(());
    }
    let endpoint = m.take_handle(0).ok_or(Error::BadHandle)?;
    let wait = match crate::wait::Registration::with_key(
        d.queue.as_handle().as_raw(),
        endpoint.as_handle(),
        dross_abi::event::READABLE | dross_abi::event::PEER_CLOSED,
        d.connections.next_key(),
    ) {
        Ok(wait) => wait,
        Err(_) => {
            let _ =
                sys::channel_write(endpoint.as_handle().as_raw(), &(-105i64).to_le_bytes(), &[]);
            return Ok(());
        }
    };
    let socket = if d.connections.len() + usize::from(d.processing) >= MAX_CONNECTIONS {
        Err(NetError::NoResources)
    } else {
        match kind {
            Phase::DatagramNew => d.engine.create_udp(Family::Ipv4),
            Phase::EchoNew => d.engine.create_echo(Family::Ipv4),
            _ => d.engine.create(),
        }
    };
    let socket = match socket {
        Ok(s) => s,
        Err(e) => {
            let _ = sys::channel_write(
                endpoint.as_handle().as_raw(),
                &(-errno(e)).to_le_bytes(),
                &[],
            );
            return Ok(());
        }
    };
    if d.admit(Connection::new(endpoint, socket, Role::Legacy(kind), wait))
        .is_err()
    {
        let _ = d.engine.close(socket);
    }
    Ok(())
}
/// Whether answering this left the stack as it was: a call that would have to wait.
pub fn left_unchanged(op: Option<u32>, reply: Option<&Message>) -> bool {
    let status = reply
        .and_then(|m| m.bytes().get(..8))
        .map(|b| i64::from_le_bytes(b.try_into().unwrap()));
    matches!(op, Some(4 | 5 | 6 | 12 | 13 | 17 | 19 | 20)) && status == Some(-11)
}
/// A socket's state as its client's kernel sees it, on its channel.
pub fn publish(c: &mut Connection) {
    use dross_abi::event::{SOCKET_ERROR, SOCKET_HANGUP, SOCKET_READABLE, SOCKET_WRITABLE, USER};
    use dross_rt::protocol::{
        datagram::rights as datagram_rights,
        network::{listener_rights, stream_rights},
    };
    let listening = (if c.snapshot.signals & 8 != 0 {
        SOCKET_READABLE
    } else {
        0
    }) | if c.snapshot.signals & 16 != 0 {
        SOCKET_HANGUP
    } else {
        0
    } | if c.error.is_some() { SOCKET_ERROR } else { 0 };
    let connected = (if c.snapshot.signals & 1 != 0 {
        SOCKET_READABLE
    } else {
        0
    }) | if c.snapshot.signals & 2 != 0 {
        SOCKET_WRITABLE
    } else {
        0
    } | if c.snapshot.signals & 16 != 0 {
        SOCKET_HANGUP
    } else {
        0
    } | if c.error.is_some() {
        SOCKET_ERROR | SOCKET_WRITABLE
    } else {
        0
    };
    let bits = match c.role {
        Role::Legacy(Phase::New | Phase::DatagramNew | Phase::EchoNew) => SOCKET_WRITABLE,
        Role::Legacy(Phase::Listen) => listening & SOCKET_READABLE,
        Role::Legacy(_) => connected,
        // A native handle sees this with the right to observe it, as its observers do.
        Role::Stream { rights } if rights & stream_rights::OBSERVE != 0 => connected,
        Role::Listener { rights, .. } if rights & listener_rights::OBSERVE != 0 => listening,
        Role::Datagram { rights } if rights & datagram_rights::OBSERVE != 0 => connected,
        _ => return,
    };
    if c.published != Some(bits) {
        c.published = Some(bits);
        // Gone only if the client is, which its channel shows.
        let _ = sys::channel_signal_peer(c.endpoint.as_handle().as_raw(), USER, bits);
    }
}
pub fn handle(d: &mut Daemon, c: &mut Connection, m: Message) {
    if m.handle_count() != 0 || m.bytes().len() < 4 {
        c.dead = true;
        return;
    }
    let bytes = m.bytes();
    let op = u32::from_le_bytes(bytes[..4].try_into().unwrap());
    let arg = &bytes[4..];
    // Allocate the ordinary scalar/error reply before any state-changing call.
    let mut scalar = match output(0, &[]) {
        Ok(m) => m,
        Err(_) => {
            c.dead = true;
            return;
        }
    };
    let result = (|| -> Result<Option<Message>, NetError> {
        match op {
            0 => {
                if !arg.is_empty() {
                    return Err(NetError::Invalid);
                }
            }
            1 if matches!(c.role, Role::Legacy(Phase::DatagramNew)) => {
                d.engine
                    .udp_bind(c.socket, IpEndpoint::V4(endpoint(arg)?))?;
                c.role = Role::Legacy(Phase::Datagram);
            }
            // ICMP echo bind: the port is the identifier, 0 for a free one.
            1 if matches!(c.role, Role::Legacy(Phase::EchoNew | Phase::Echo)) => {
                if matches!(c.role, Role::Legacy(Phase::Echo)) {
                    return Err(NetError::Invalid);
                }
                d.engine.echo_bind(c.socket, endpoint(arg)?)?;
                c.role = Role::Legacy(Phase::Echo);
            }
            // ICMP echo send to: an address, whose port is ignored, then an echo request's ICMP header and data.
            12 if matches!(c.role, Role::Legacy(Phase::EchoNew | Phase::Echo)) => {
                if arg.len() < 16 {
                    return Err(NetError::Invalid);
                }
                let destination = endpoint(&arg[..16])?;
                let message = &arg[16..];
                if message.len() < oscar_netstack3_engine::ECHO_HEADER || message[..2] != [8, 0] {
                    return Err(NetError::Invalid);
                }
                if matches!(c.role, Role::Legacy(Phase::EchoNew)) {
                    d.engine.echo_bind(
                        c.socket,
                        Endpoint {
                            address: [0; 4],
                            port: 0,
                        },
                    )?;
                    c.role = Role::Legacy(Phase::Echo);
                }
                let count = d
                    .engine
                    .echo_send_to(c.socket, message, destination.address)?;
                scalar.bytes_mut()[..8].copy_from_slice(&(count as i64).to_le_bytes());
            }
            // ICMP echo receive from: the count, who replied, the address it replied to, then the reply's ICMP header
            // and data, cut to the maximum.
            17 => {
                if arg.len() != 8 {
                    return Err(NetError::Invalid);
                }
                match c.role {
                    Role::Legacy(Phase::Echo) => {}
                    Role::Legacy(Phase::EchoNew) => return Err(NetError::WouldBlock),
                    _ => return Err(NetError::Invalid),
                }
                let max = (u32::from_le_bytes(arg[..4].try_into().unwrap()) as usize).min(MAX_IO);
                let peek = u32::from_le_bytes(arg[4..].try_into().unwrap()) != 0;
                let mut response =
                    message_with_space(40 + max).map_err(|_| NetError::NoResources)?;
                let read =
                    d.engine
                        .echo_recv_from(c.socket, &mut response.bytes_mut()[40..], peek)?;
                let (IpEndpoint::V4(sender), IpEndpoint::V4(local)) = (read.sender, read.local)
                else {
                    return Err(NetError::Unsupported);
                };
                response.truncate_bytes(40 + read.copied);
                response.bytes_mut()[..8].copy_from_slice(&(read.copied as i64).to_le_bytes());
                response.bytes_mut()[8..24].copy_from_slice(&sockaddr(sender));
                response.bytes_mut()[24..40].copy_from_slice(&sockaddr(local));
                return Ok(Some(response));
            }
            // send to: an address, then the datagram. The first send gives an unbound socket a port.
            12 => {
                if arg.len() < 16
                    || !matches!(c.role, Role::Legacy(Phase::DatagramNew | Phase::Datagram))
                {
                    return Err(NetError::Invalid);
                }
                let destination = endpoint(&arg[..16])?;
                if matches!(c.role, Role::Legacy(Phase::DatagramNew)) {
                    d.engine.udp_bind(
                        c.socket,
                        IpEndpoint::V4(Endpoint {
                            address: [0; 4],
                            port: 0,
                        }),
                    )?;
                    c.role = Role::Legacy(Phase::Datagram);
                }
                let bytes = &arg[16..];
                let count = d
                    .engine
                    .send_to(c.socket, bytes, Some(IpEndpoint::V4(destination)))?;
                scalar.bytes_mut()[..8].copy_from_slice(&(count as i64).to_le_bytes());
            }
            // receive from: the count, the sender's address, then the datagram, cut to the maximum.
            13 => {
                if arg.len() != 8 {
                    return Err(NetError::Invalid);
                }
                if !matches!(c.role, Role::Legacy(Phase::Datagram)) {
                    return Err(NetError::WouldBlock);
                }
                let max = (u32::from_le_bytes(arg[..4].try_into().unwrap()) as usize).min(MAX_IO);
                let peek = u32::from_le_bytes(arg[4..].try_into().unwrap()) != 0;
                let mut response =
                    message_with_space(24 + max).map_err(|_| NetError::NoResources)?;
                let read = d
                    .engine
                    .recv_from(c.socket, &mut response.bytes_mut()[24..], peek)?;
                let IpEndpoint::V4(sender) = read.sender else {
                    return Err(NetError::Unsupported);
                };
                response.truncate_bytes(24 + read.copied);
                response.bytes_mut()[..8].copy_from_slice(&(read.copied as i64).to_le_bytes());
                response.bytes_mut()[8..24].copy_from_slice(&sockaddr(sender));
                return Ok(Some(response));
            }
            // send many (19): a count, then each datagram as its address, its length and its bytes. How many went; a
            // failure after the first ends the run, as sendmmsg's does.
            19 => {
                if arg.len() < 4 || !matches!(c.role, Role::Legacy(Phase::DatagramNew | Phase::Datagram)) {
                    return Err(NetError::Invalid);
                }
                if matches!(c.role, Role::Legacy(Phase::DatagramNew)) {
                    d.engine.udp_bind(c.socket, IpEndpoint::V4(Endpoint { address: [0; 4], port: 0 }))?;
                    c.role = Role::Legacy(Phase::Datagram);
                }
                let count = u32::from_le_bytes(arg[..4].try_into().unwrap());
                let mut rest = &arg[4..];
                let mut sent = 0i64;
                for _ in 0..count {
                    if rest.len() < 20 {
                        return Err(NetError::Invalid);
                    }
                    let length = u32::from_le_bytes(rest[16..20].try_into().unwrap()) as usize;
                    let Some(bytes) = 20usize.checked_add(length).and_then(|end| rest.get(20..end)) else { return Err(NetError::Invalid) };
                    let send = |d: &mut Daemon| {
                        endpoint(&rest[..16]).and_then(|to| d.engine.send_to(c.socket, bytes, Some(IpEndpoint::V4(to))))
                    };
                    let mut result = send(d);
                    if sent > 0 && matches!(result, Err(NetError::WouldBlock)) {
                        // One to this machine waits for the last to be delivered, as the loop would between requests.
                        d.engine.pump(sys::clock());
                        result = send(d);
                    }
                    match result {
                        Ok(_) => sent += 1,
                        Err(e) if sent == 0 => return Err(e),
                        Err(_) => break,
                    }
                    rest = &rest[20 + length..];
                }
                scalar.bytes_mut()[..8].copy_from_slice(&sent.to_le_bytes());
            }
            // receive many (20): up to a count of datagrams, each cut to a maximum, as many as one reply holds. The count,
            // then each as its sender's address, the bytes copied, its whole length, and the bytes.
            20 => {
                if arg.len() != 8 {
                    return Err(NetError::Invalid);
                }
                if !matches!(c.role, Role::Legacy(Phase::Datagram)) {
                    return Err(NetError::WouldBlock);
                }
                let want = u32::from_le_bytes(arg[..4].try_into().unwrap()).clamp(1, 1024);
                let each = (u32::from_le_bytes(arg[4..].try_into().unwrap()) as usize).min(MAX_IO);
                let mut response = message_with_space(8 + 24 + MAX_IO).map_err(|_| NetError::NoResources)?;
                let mut at = 8;
                let mut count = 0u32;
                while count < want {
                    let room = response.bytes().len() - at - 24;
                    if count > 0 {
                        // Only whole datagrams after the first, cut to `each` as asked, never by the reply's end.
                        let mut none = [0u8; 0];
                        match d.engine.recv_from(c.socket, &mut none, true) {
                            Ok(next) if next.original_len.min(each) <= room => {}
                            _ => break,
                        }
                    }
                    let out = &mut response.bytes_mut()[at + 24..at + 24 + each.min(room)];
                    let read = match d.engine.recv_from(c.socket, out, false) {
                        Ok(read) => read,
                        Err(e) if count == 0 => return Err(e),
                        Err(_) => break,
                    };
                    let IpEndpoint::V4(sender) = read.sender else {
                        if count == 0 {
                            return Err(NetError::Unsupported);
                        }
                        break;
                    };
                    let header = &mut response.bytes_mut()[at..at + 24];
                    header[..16].copy_from_slice(&sockaddr(sender));
                    header[16..20].copy_from_slice(&(read.copied as u32).to_le_bytes());
                    header[20..24].copy_from_slice(&(read.original_len as u32).to_le_bytes());
                    at += 24 + read.copied;
                    count += 1;
                    if response.bytes().len() - at < 24 {
                        break;
                    }
                }
                response.truncate_bytes(at);
                response.bytes_mut()[..8].copy_from_slice(&i64::from(count).to_le_bytes());
                return Ok(Some(response));
            }
            1 => {
                let ep = endpoint(arg)?;
                if !matches!(c.role, Role::Legacy(Phase::New)) {
                    return Err(NetError::WrongState);
                }
                d.engine.bind(c.socket, ep)?;
            }
            2 => {
                if arg.len() != 4 || !matches!(c.role, Role::Legacy(Phase::New)) {
                    return Err(NetError::WrongState);
                }
                let backlog = u32::from_le_bytes(arg.try_into().unwrap()) as usize;
                d.engine.listen(c.socket, backlog)?;
                c.role = Role::Legacy(Phase::Listen);
            }
            3 => {
                let ep = endpoint(arg)?;
                if let Some(error) = c.error {
                    return Err(error);
                }
                if matches!(c.role, Role::Legacy(Phase::Listen)) {
                    return Err(NetError::WrongState);
                }
                match d.engine.connect(c.socket, ep) {
                    Ok(()) => {
                        c.connecting = false;
                        c.role = Role::Legacy(Phase::Stream);
                    }
                    Err(NetError::WouldBlock) => {
                        c.connecting = true;
                        c.role = Role::Legacy(Phase::Stream);
                        return Err(NetError::WouldBlock);
                    }
                    Err(e) => {
                        if matches!(
                            e,
                            NetError::Refused
                                | NetError::Reset
                                | NetError::TimedOut
                                | NetError::NoRoute
                        ) {
                            c.error = Some(e);
                        }
                        return Err(e);
                    }
                }
            }
            4 => {
                if !arg.is_empty() || !matches!(c.role, Role::Legacy(Phase::Listen)) {
                    return Err(NetError::WrongState);
                }
                if d.connections.len() + usize::from(d.processing) >= MAX_CONNECTIONS {
                    return Err(NetError::NoResources);
                }
                let (server, client) = Channel::pair().map_err(|_| NetError::NoResources)?;
                let wait = crate::wait::Registration::with_key(
                    d.queue.as_handle().as_raw(),
                    server.as_handle().as_untyped(),
                    dross_abi::event::READABLE | dross_abi::event::PEER_CLOSED,
                    d.connections.next_key(),
                )
                .map_err(|_| NetError::NoResources)?;
                let mut response = message_with_space(24).map_err(|_| NetError::NoResources)?;
                response
                    .try_push_handle(client.into_untyped())
                    .map_err(|_| NetError::NoResources)?;
                let (socket, peer) = d.engine.accept(c.socket)?;
                response.bytes_mut()[8..24].copy_from_slice(&sockaddr(peer));
                if d.admit(Connection::new(
                    server.into_untyped(),
                    socket,
                    Role::Legacy(Phase::Stream),
                    wait,
                ))
                .is_err()
                {
                    let _ = d.engine.close(socket);
                    return Err(NetError::NoResources);
                }
                return Ok(Some(response));
            }
            5 => {
                if arg.len() != 8 {
                    return Err(NetError::Invalid);
                }
                if !matches!(c.role, Role::Legacy(Phase::Stream)) {
                    return Err(NetError::NotConnected);
                }
                let max = (u32::from_le_bytes(arg[..4].try_into().unwrap()) as usize).min(MAX_IO);
                let peek = u32::from_le_bytes(arg[4..].try_into().unwrap()) != 0;
                let mut response =
                    message_with_space(8 + max).map_err(|_| NetError::NoResources)?;
                let count = d
                    .engine
                    .read(c.socket, &mut response.bytes_mut()[8..], peek)?;
                response.truncate_bytes(8 + count);
                response.bytes_mut()[..8].copy_from_slice(&(count as i64).to_le_bytes());
                return Ok(Some(response));
            }
            6 => {
                if !matches!(c.role, Role::Legacy(Phase::Stream)) {
                    return Err(NetError::NotConnected);
                }
                let count = d.engine.write(c.socket, &arg[..arg.len().min(MAX_IO)])?;
                scalar.bytes_mut()[..8].copy_from_slice(&(count as i64).to_le_bytes());
            }
            8 => {
                if arg.len() != 4 || !matches!(c.role, Role::Legacy(Phase::Stream)) {
                    return Err(NetError::NotConnected);
                }
                let direction = match u32::from_le_bytes(arg.try_into().unwrap()) {
                    0 => Shutdown::Read,
                    1 => Shutdown::Write,
                    2 => Shutdown::Both,
                    _ => return Err(NetError::Invalid),
                };
                d.engine.shutdown(c.socket, direction)?;
            }
            9 | 10 => {
                if !arg.is_empty() {
                    return Err(NetError::Invalid);
                }
                let ep = if op == 9
                    && matches!(c.role, Role::Legacy(Phase::DatagramNew | Phase::EchoNew))
                {
                    Endpoint {
                        address: [0; 4],
                        port: 0,
                    }
                } else if op == 9 {
                    d.engine.local_addr(c.socket)?
                } else {
                    d.engine.peer_addr(c.socket)?
                };
                return Ok(Some(
                    output(0, &sockaddr(ep)).map_err(|_| NetError::NoResources)?,
                ));
            }
            11 => {
                if !arg.is_empty() {
                    return Err(NetError::Invalid);
                }
                c.refresh(&mut d.engine);
                let value = c
                    .error
                    .take()
                    .or_else(|| d.engine.take_error(c.socket).ok().flatten())
                    .map(errno)
                    .unwrap_or(0);
                let _ = d.engine.take_error(c.socket);
                scalar.bytes_mut()[..8].copy_from_slice(&value.to_le_bytes());
            }
            15 => {
                if arg.len() != 8 {
                    return Err(NetError::Invalid);
                }
                d.engine.set_tcp_option(
                    c.socket,
                    u32::from_le_bytes(arg[..4].try_into().unwrap()),
                    u32::from_le_bytes(arg[4..].try_into().unwrap()),
                )?;
            }
            16 => {
                if arg.len() != 4 {
                    return Err(NetError::Invalid);
                }
                let value = d
                    .engine
                    .tcp_option(c.socket, u32::from_le_bytes(arg.try_into().unwrap()))?;
                scalar.bytes_mut()[..8].copy_from_slice(&u64::from(value).to_le_bytes());
            }
            // TCP info: the record ONET.md lays out.
            18 => {
                if !arg.is_empty() {
                    return Err(NetError::Invalid);
                }
                if !matches!(
                    c.role,
                    Role::Legacy(Phase::New | Phase::Listen | Phase::Stream)
                ) {
                    return Err(NetError::Unsupported);
                }
                let record = tcp_info_record(&d.engine.tcp_info(c.socket)?);
                return Ok(Some(
                    output(0, &record).map_err(|_| NetError::NoResources)?,
                ));
            }
            14 => {
                if !arg.is_empty() {
                    return Err(NetError::Invalid);
                }
                let interface = d.engine.interface();
                let mut info = [0; 20];
                info[..6].copy_from_slice(&interface.mac);
                info[6] = u8::from(interface.up);
                info[7] = interface.prefix;
                info[8..12].copy_from_slice(&interface.mtu.to_le_bytes());
                info[12..16].copy_from_slice(&interface.address);
                info[16..20].copy_from_slice(&interface.gateway.unwrap_or([0; 4]));
                return Ok(Some(output(0, &info).map_err(|_| NetError::NoResources)?));
            }
            _ => {
                scalar.bytes_mut()[..8].copy_from_slice(&(-38i64).to_le_bytes());
            }
        }
        Ok(None)
    })();
    match result {
        Ok(Some(reply)) => c.reply = Some(reply),
        Ok(None) => c.reply = Some(scalar),
        Err(error) => {
            scalar.bytes_mut()[..8].copy_from_slice(&(-errno(error)).to_le_bytes());
            c.reply = Some(scalar);
        }
    }
}
