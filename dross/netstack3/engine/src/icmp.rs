//! ICMP echo sockets, IPv4 only: what ping sends and hears. A socket has an identifier, as a UDP socket has a port,
//! chosen when it is bound or first sends. Core puts that identifier and the checksum into each request and gives the
//! socket only the replies that carry it.
use super::*;
use either::Either;
use netstack3_core::icmp::IcmpSocketId;
use netstack3_datagram::{SendToError, SocketInfo as EchoInfo};
use oscar_netstack3_native::datagrams::EchoRx;
type CoreEcho = IcmpSocketId<Ipv4, WeakDeviceId<Bindings>, Bindings>;
/// ICMPv4 echo request and its header length.
const ECHO_REQUEST: u8 = 8;
pub const ECHO_HEADER: usize = 8;
pub(super) struct EchoSocket {
    pub(super) id: SocketId,
    core: CoreEcho,
    bound: bool,
    /// The last loopback alias it sent to, which its replies come back from.
    remote: Option<[u8; 4]>,
    read_closed: bool,
    write_closed: bool,
    error: Option<Error>,
}
fn send_error(e: SendToError<packet_formats::error::ParseError>) -> Error {
    match e {
        SendToError::NotWriteable => Error::BrokenPipe,
        SendToError::LocalAddress(e) => match e {
            netstack3_core::error::LocalAddressError::FailedToAllocateLocalPort => {
                Error::NoResources
            }
            netstack3_core::error::LocalAddressError::AddressInUse => Error::AddressInUse,
            _ => Error::AddressUnavailable,
        },
        SendToError::CreateAndSend(netstack3_ip::socket::IpSockCreateAndSendError::Send(
            netstack3_ip::socket::IpSockSendError::Mtu,
        )) => Error::MessageTooLarge,
        SendToError::CreateAndSend(_) => Error::NoRoute,
        SendToError::SerializeError(_) => Error::Invalid,
        _ => Error::Invalid,
    }
}
impl Engine {
    pub(super) fn echo_index(&self, id: SocketId) -> Option<usize> {
        self.echoes.iter().position(|s| s.id == id)
    }
    fn echo(&self, id: SocketId) -> Result<usize, Error> {
        self.echo_index(id).ok_or(Error::BadSocket)
    }
    /// A new ICMP echo socket, counted with the others against `MAX_SOCKETS`. Only IPv4.
    pub fn create_echo(&mut self, family: Family) -> Result<SocketId, Error> {
        if family != Family::Ipv4 {
            return Err(Error::Unsupported);
        }
        if self.accounted() >= MAX_SOCKETS || self.bindings.failed() {
            return Err(Error::NoResources);
        }
        self.echoes.try_reserve(1).map_err(|_| Error::NoResources)?;
        let id = SocketId(self.next_id);
        self.next_id = self.next_id.checked_add(1).ok_or(Error::NoResources)?;
        let core = self
            .api()
            .icmp_echo::<Ipv4>()
            .create_with(EchoRx::default());
        self.echoes.push(EchoSocket {
            id,
            core,
            bound: false,
            remote: None,
            read_closed: false,
            write_closed: false,
            error: None,
        });
        Ok(id)
    }
    /// Binds to a local address, or any with 0.0.0.0, and an identifier, or one free if `identifier` is 0. Once only.
    pub fn echo_bind(&mut self, id: SocketId, local: Endpoint) -> Result<(), Error> {
        let i = self.echo(id)?;
        if self.echoes[i].bound {
            return Err(Error::WrongState);
        }
        if local.address != [0; 4] && !self.is_local(local.address) {
            return Err(Error::AddressUnavailable);
        }
        self.ensure_local_alias(local.address)?;
        let core = self.echoes[i].core.clone();
        self.api()
            .icmp_echo::<Ipv4>()
            .bind(
                &core,
                SpecifiedAddr::new(Ipv4Addr::new(local.address)).map(ZonedAddr::Unzoned),
                NonZeroU16::new(local.port),
            )
            .map_err(|e| match e {
                Either::Left(_) => Error::WrongState,
                Either::Right(e) => match e {
                    netstack3_core::error::LocalAddressError::AddressInUse => Error::AddressInUse,
                    netstack3_core::error::LocalAddressError::FailedToAllocateLocalPort => {
                        Error::NoResources
                    }
                    _ => Error::AddressUnavailable,
                },
            })?;
        self.echoes[i].bound = true;
        Ok(())
    }
    /// Sends one echo request: `message` is its ICMP header and data. Core replaces the identifier with the socket's
    /// and fills in the checksum; the sequence number and data go as given. Binds an unbound socket first, to any
    /// address and a free identifier. Other ICMP messages are refused.
    pub fn echo_send_to(
        &mut self,
        id: SocketId,
        message: &[u8],
        remote: [u8; 4],
    ) -> Result<usize, Error> {
        let i = self.echo(id)?;
        if self.echoes[i].write_closed {
            return Err(Error::BrokenPipe);
        }
        if let Some(e) = self.echoes[i].error {
            return Err(e);
        }
        if message.len() < ECHO_HEADER || message[0] != ECHO_REQUEST || message[1] != 0 {
            return Err(Error::Invalid);
        }
        if remote == [0; 4] {
            return Err(Error::Invalid);
        }
        let local = self.is_local(remote);
        if !self.reaches(Family::Ipv4) && !local {
            return Err(Error::NoRoute);
        }
        if local {
            self.loopback_pending |= self.bindings.take_rx_pending();
            if self.loopback_pending {
                return Err(Error::WouldBlock);
            }
        }
        if message.len() > self.config.mtu as usize - 20 {
            return Err(Error::MessageTooLarge);
        }
        if self.bindings.external_frame_count() >= oscar_netstack3_native::MAX_FRAMES {
            return Err(Error::WouldBlock);
        }
        if !self.echoes[i].bound {
            self.echo_bind(
                id,
                Endpoint {
                    address: [0; 4],
                    port: 0,
                },
            )?;
        }
        self.ensure_local_alias(remote)?;
        if remote[0] == 127 {
            self.echoes[i].remote = Some(remote);
        }
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(message.len())
            .map_err(|_| Error::NoResources)?;
        bytes.extend_from_slice(message);
        let core = self.echoes[i].core.clone();
        self.api()
            .icmp_echo::<Ipv4>()
            .send_to(
                &core,
                Some(ZonedAddr::Unzoned(
                    SpecifiedAddr::new(Ipv4Addr::new(remote)).unwrap(),
                )),
                Buf::new(bytes, ..),
                (),
            )
            .map_err(send_error)?;
        Ok(message.len())
    }
    /// The next reply: its ICMP header and data, cut to `out`. `sender` is who replied, with port 0, and `local` the
    /// address it was sent to, with the socket's identifier as its port.
    pub fn echo_recv_from(
        &mut self,
        id: SocketId,
        out: &mut [u8],
        peek: bool,
    ) -> Result<DatagramRead, Error> {
        let i = self.echo(id)?;
        if self.echoes[i].read_closed {
            return Err(Error::BrokenPipe);
        }
        let (meta, interface, copied, original_len) = self.echoes[i]
            .core
            .external_data()
            .receive(out, peek)
            .ok_or_else(|| self.echoes[i].error.unwrap_or(Error::WouldBlock))?;
        let identifier = match self.echo_local_addr(id)? {
            IpEndpoint::V4(e) => e.port,
            IpEndpoint::V6(_) => 0,
        };
        Ok(DatagramRead {
            copied,
            original_len,
            truncated: copied < original_len,
            sender: IpEndpoint::V4(Endpoint {
                address: meta.src.ipv4_bytes(),
                port: 0,
            }),
            local: IpEndpoint::V4(Endpoint {
                address: meta.dst.ipv4_bytes(),
                port: identifier,
            }),
            interface,
        })
    }
    pub(super) fn echo_error(&mut self, id: SocketId, take: bool) -> Result<Option<Error>, Error> {
        let i = self.echo(id)?;
        Ok(if take {
            self.echoes[i].error.take()
        } else {
            self.echoes[i].error
        })
    }
    pub(super) fn echo_shutdown(&mut self, id: SocketId, dir: Shutdown) -> Result<(), Error> {
        let i = self.echo(id)?;
        if matches!(dir, Shutdown::Read | Shutdown::Both) {
            self.echoes[i].read_closed = true;
            self.echoes[i].core.external_data().shutdown_receive();
        }
        if matches!(dir, Shutdown::Write | Shutdown::Both) {
            self.echoes[i].write_closed = true;
        }
        Ok(())
    }
    pub(super) fn echo_readiness(&mut self, id: SocketId) -> Result<Readiness, Error> {
        let i = self.echo(id)?;
        self.loopback_pending |= self.bindings.take_rx_pending();
        let s = &self.echoes[i];
        let error = s.error.is_some();
        Ok(Readiness {
            readable: s.core.external_data().readable() || s.read_closed || error,
            writable: (!s.write_closed
                && !self.loopback_pending
                && self.bindings.external_frame_count() < oscar_netstack3_native::MAX_FRAMES)
                || error,
            connected: false,
            hangup: s.read_closed && s.write_closed,
            error,
            accept: false,
        })
    }
    pub(super) fn echo_close(&mut self, id: SocketId) -> Result<(), Error> {
        let i = self.echo(id)?;
        let s = self.echoes.swap_remove(i);
        let _ = self.api().icmp_echo::<Ipv4>().close(s.core);
        Ok(())
    }
    /// The bound address, with the identifier as its port; all zero until it is bound.
    pub(super) fn echo_local_addr(&mut self, id: SocketId) -> Result<IpEndpoint, Error> {
        let i = self.echo(id)?;
        let core = self.echoes[i].core.clone();
        let (address, port) = match self.api().icmp_echo::<Ipv4>().get_info(&core) {
            EchoInfo::Unbound => ([0; 4], 0),
            EchoInfo::Listener(x) => (
                x.local_ip.map_or([0; 4], |a| a.addr().ipv4_bytes()),
                x.local_identifier.get(),
            ),
            EchoInfo::Connected(x) => (x.local_ip.addr().ipv4_bytes(), x.local_identifier.get()),
        };
        Ok(IpEndpoint::V4(Endpoint { address, port }))
    }
    /// Replies held, their bytes, and replies dropped because the queue was full.
    pub fn echo_queue_usage(&self, id: SocketId) -> Result<(usize, usize, u64), Error> {
        let i = self.echo(id)?;
        Ok(self.echoes[i].core.external_data().counters())
    }
    pub(super) fn echo_lost_address(&mut self, address: [u8; 4]) {
        for i in 0..self.echoes.len() {
            let id = self.echoes[i].id;
            if matches!(self.echo_local_addr(id), Ok(IpEndpoint::V4(e)) if e.address == address) {
                self.echoes[i].error = Some(Error::NoRoute);
            }
        }
    }
    pub(super) fn echo_uses_alias(&mut self, alias: [u8; 4]) -> bool {
        for i in 0..self.echoes.len() {
            let id = self.echoes[i].id;
            if self.echoes[i].remote == Some(alias)
                || matches!(self.echo_local_addr(id), Ok(IpEndpoint::V4(e)) if e.address == alias)
            {
                return true;
            }
        }
        false
    }
}
