//! DHCPv4 client (RFC 2131, RFC 2132) as a state machine: frames and time go in, frames and lease changes come out.
//! It has no sockets, as it has to speak before there is an address and broadcast from 0.0.0.0, and no system calls,
//! so that it can run against a fake server on a host.
#![no_std]
extern crate alloc;
mod wire;
use alloc::vec::Vec;
pub use wire::{Message, Reply, Request, is_client_frame, parse};

const SECOND: u64 = 1_000_000_000;
/// RFC 2131 section 4.4.5: no less than this between retransmissions while renewing or rebinding.
const MIN_RETRANSMIT: u64 = 60 * SECOND;
/// RFC 2131 section 3.1.5: after declining an address, wait at least this before starting again.
const DECLINE_WAIT: u64 = 10 * SECOND;
const PROBE_WAIT: u64 = SECOND;
const REQUEST_TRIES: u32 = 4;
const REBOOT_TRIES: u32 = 3;
const REBOOT_WAIT: u64 = 2 * SECOND;
/// A lease of u32::MAX seconds never ends.
const NEVER: u64 = u64::MAX;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Lease {
    pub address: [u8; 4],
    pub prefix: u8,
    pub gateway: Option<[u8; 4]>,
    /// DNS servers, most preferred first.
    pub dns: [Option<[u8; 4]>; 2],
    pub server: [u8; 4],
    /// Where a renewal goes: whoever sent the acknowledgement, which may be a relay.
    pub server_mac: [u8; 6],
    pub seconds: u32,
    /// In nanoseconds of the clock passed in.
    pub renew_at: u64,
    pub rebind_at: u64,
    pub expires_at: u64,
}

/// What the stack has to do, or be told.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// Use this address. It may be the same one with new times or a new gateway.
    Bound(Lease),
    /// The address is no longer ours.
    Lost,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Link,
    /// Nothing until `until`, then a discover.
    Init { until: u64 },
    Selecting { xid: u32, started: u64, wait: u64, resend: u64 },
    Requesting { xid: u32, started: u64, offer: Reply, tries: u32, resend: u64 },
    /// Is anyone using it? No one's been told yet that it's ours.
    Probing { xid: u32, lease: Lease, until: u64 },
    Bound,
    Renewing { xid: u32, started: u64, resend: u64 },
    Rebinding { xid: u32, started: u64, resend: u64 },
    /// Back on a link with a lease that may not hold on this one.
    Rebooting { xid: u32, started: u64, tries: u32, resend: u64 },
}

pub struct Client {
    mac: [u8; 6],
    /// Renew this much sooner than the server asks, if it's sooner. A client may renew whenever it likes.
    renew_after: Option<u64>,
    state: State,
    lease: Option<Lease>,
    link: bool,
    /// The machine's name, sent with each request.
    hostname: Option<Vec<u8>>,
}

impl Client {
    pub fn new(mac: [u8; 6], renew_after_seconds: Option<u32>) -> Self {
        Self {
            mac,
            renew_after: renew_after_seconds.map(|s| s as u64 * SECOND),
            state: State::Link,
            lease: None,
            link: false,
            hostname: None,
        }
    }
    /// Sends `name` with each request, as the machine's host name: 1 to 63 letters, digits and hyphens, not starting
    /// or ending with a hyphen (RFC 1123). Anything else isn't sent.
    pub fn with_hostname(mut self, name: &str) -> Self {
        let b = name.as_bytes();
        let valid = (1..=63).contains(&b.len())
            && b.iter().all(|c| c.is_ascii_alphanumeric() || *c == b'-')
            && b[0] != b'-'
            && b[b.len() - 1] != b'-';
        self.hostname = valid.then(|| b.to_vec());
        self
    }
    pub fn lease(&self) -> Option<&Lease> {
        self.lease.as_ref()
    }
    /// Whether the lease in hand has been checked, so an address can be used.
    pub fn is_bound(&self) -> bool {
        self.lease.is_some() && !matches!(self.state, State::Probing { .. } | State::Requesting { .. })
    }
    /// When to call `poll` next.
    pub fn deadline(&self) -> u64 {
        match self.state {
            State::Link => NEVER,
            State::Init { until } => until,
            State::Selecting { resend, .. } => resend,
            State::Requesting { resend, .. } => resend,
            State::Probing { until, .. } => until,
            State::Bound => self.lease.map_or(NEVER, |l| l.renew_at),
            State::Renewing { resend, .. } => resend.min(self.lease.map_or(NEVER, |l| l.rebind_at)),
            State::Rebinding { resend, .. } => resend.min(self.lease.map_or(NEVER, |l| l.expires_at)),
            State::Rebooting { resend, .. } => resend.min(self.lease.map_or(NEVER, |l| l.expires_at)),
        }
    }
    /// A link coming up may mean another network, so what we hold is checked again (RFC 2131 section 3.2).
    pub fn set_link(&mut self, up: bool, now: u64, entropy: u64) {
        if up == self.link {
            return;
        }
        self.link = up;
        self.state = if !up {
            State::Link
        } else if self.lease.is_some() {
            State::Rebooting { xid: entropy as u32, started: now, tries: 0, resend: now }
        } else {
            // RFC 2131 section 4.4.1: wait a random 1 to 10 seconds is for many clients booting at once. There's
            // little to gain here compared with a slower start for everything that needs the address.
            State::Init { until: now }
        };
    }
    /// Frames from `is_client_frame`, or any ARP frame.
    pub fn receive(&mut self, frame: &[u8], now: u64, entropy: u64) -> (Option<Event>, Option<Vec<u8>>) {
        if let State::Probing { xid, lease, .. } = self.state {
            if wire::claims(frame, self.mac, lease.address) {
                let decline = wire::build(self.mac, self.hostname.as_deref(), &Request {
                    xid,
                    message: Message::Decline,
                    seconds: 0,
                    ciaddr: [0; 4],
                    requested: Some(lease.address),
                    server: Some(lease.server),
                    destination: None,
                });
                self.state = State::Init { until: now + DECLINE_WAIT };
                self.lease = None;
                return (None, Some(decline));
            }
            return (None, None);
        }
        let xid = match self.state {
            State::Selecting { xid, .. }
            | State::Requesting { xid, .. }
            | State::Renewing { xid, .. }
            | State::Rebinding { xid, .. }
            | State::Rebooting { xid, .. } => xid,
            _ => return (None, None),
        };
        let Ok(Some(reply)) = parse(frame, self.mac, xid) else {
            return (None, None);
        };
        let source: [u8; 6] = frame[6..12].try_into().unwrap();
        match self.state {
            State::Selecting { xid, started, .. } => {
                if reply.message == Message::Offer && reply.lease_seconds.is_some() && reply.mask.is_some() {
                    self.state = State::Requesting { xid, started, offer: reply, tries: 0, resend: now };
                }
                (None, None)
            }
            State::Requesting { offer, .. } => {
                if reply.server != offer.server {
                    return (None, None);
                }
                match reply.message {
                    Message::Nak => {
                        self.state = State::Init { until: now + SECOND };
                        (None, None)
                    }
                    Message::Ack if reply.address == offer.address => {
                        let Some(lease) = self.lease_from(&reply, Some(&offer), source, now) else {
                            self.state = State::Init { until: now + DECLINE_WAIT };
                            return (None, None);
                        };
                        let probe = wire::arp_probe(self.mac, lease.address);
                        self.state = State::Probing { xid: entropy as u32, lease, until: now + PROBE_WAIT };
                        (None, Some(probe))
                    }
                    _ => (None, None),
                }
            }
            State::Renewing { .. } | State::Rebinding { .. } | State::Rebooting { .. } => match reply.message {
                Message::Nak => (self.lose(now), None),
                Message::Ack => {
                    let Some(held) = self.lease else { return (None, None) };
                    if reply.address != held.address {
                        return (self.lose(now), None);
                    }
                    let Some(mut lease) = self.lease_from(&reply, None, source, now) else {
                        return (None, None);
                    };
                    // An acknowledgement needn't repeat the parameters.
                    if lease.gateway.is_none() {
                        lease.gateway = held.gateway;
                    }
                    self.lease = Some(lease);
                    self.state = State::Bound;
                    (Some(Event::Bound(lease)), None)
                }
                _ => (None, None),
            },
            _ => (None, None),
        }
    }
    fn lose(&mut self, now: u64) -> Option<Event> {
        self.state = State::Init { until: now };
        self.lease.take().map(|_| Event::Lost)
    }
    fn lease_from(&self, reply: &Reply, offer: Option<&Reply>, source: [u8; 6], now: u64) -> Option<Lease> {
        let seconds = reply.lease_seconds.or(offer.and_then(|o| o.lease_seconds))?;
        let held = self.lease.as_ref();
        let prefix = match reply.mask.or(offer.and_then(|o| o.mask)) {
            Some(mask) => wire::prefix(mask).ok()?,
            None => held?.prefix,
        };
        if seconds == 0 {
            return None;
        }
        let (renew_at, rebind_at, expires_at) = if seconds == u32::MAX {
            (NEVER, NEVER, NEVER)
        } else {
            let total = seconds as u64 * SECOND;
            // RFC 2131 section 4.4.5: 0.5 and 0.875 of the lease unless the server says otherwise.
            let mut rebind = reply.rebind_seconds.map_or(total / 8 * 7, |s| s as u64 * SECOND).min(total);
            let renew = reply.renew_seconds.map_or(total / 2, |s| s as u64 * SECOND).min(rebind);
            rebind = rebind.max(renew);
            (now + renew, now + rebind, now + total)
        };
        let renew_at = match self.renew_after {
            Some(after) => renew_at.min(now.saturating_add(after)),
            None => renew_at,
        };
        Some(Lease {
            address: reply.address,
            prefix,
            gateway: reply.router.or(offer.and_then(|o| o.router)),
            dns: if reply.dns[0].is_some() { reply.dns } else { offer.map_or([None; 2], |o| o.dns) },
            server: reply.server,
            server_mac: source,
            seconds,
            renew_at: renew_at.min(rebind_at),
            rebind_at,
            expires_at,
        })
    }
    /// Timers. At most one frame each call: call again, until the deadline has moved past `now`.
    pub fn poll(&mut self, now: u64, entropy: u64) -> (Option<Event>, Option<Vec<u8>>) {
        if self.deadline() > now {
            return (None, None);
        }
        let jitter = (entropy >> 32) % (2 * SECOND);
        match self.state {
            State::Link => (None, None),
            State::Init { .. } => {
                self.state = State::Selecting { xid: entropy as u32, started: now, wait: 4 * SECOND, resend: now };
                self.poll(now, entropy)
            }
            State::Selecting { xid, started, wait, resend } => {
                debug_assert!(resend <= now);
                // RFC 2131 section 4.1: 4, 8, 16, 32, then 64 seconds, each plus or minus one.
                self.state = State::Selecting {
                    xid,
                    started,
                    wait: (wait * 2).min(64 * SECOND),
                    resend: now + wait - SECOND + jitter,
                };
                (None, Some(wire::build(self.mac, self.hostname.as_deref(), &Request {
                    xid,
                    message: Message::Discover,
                    seconds: elapsed(now, started),
                    ciaddr: [0; 4],
                    requested: None,
                    server: None,
                    destination: None,
                })))
            }
            State::Requesting { xid, started, offer, tries, .. } => {
                if tries == REQUEST_TRIES {
                    self.state = State::Init { until: now };
                    return self.poll(now, entropy);
                }
                self.state = State::Requesting {
                    xid,
                    started,
                    offer,
                    tries: tries + 1,
                    resend: now + (2 * SECOND << tries),
                };
                (None, Some(wire::build(self.mac, self.hostname.as_deref(), &Request {
                    xid,
                    message: Message::Request,
                    seconds: elapsed(now, started),
                    ciaddr: [0; 4],
                    requested: Some(offer.address),
                    server: Some(offer.server),
                    destination: None,
                })))
            }
            State::Probing { lease, .. } => {
                // No one answered: it's ours.
                self.lease = Some(lease);
                self.state = State::Bound;
                (Some(Event::Bound(lease)), None)
            }
            State::Bound => {
                self.state = State::Renewing { xid: entropy as u32, started: now, resend: now };
                self.poll(now, entropy)
            }
            State::Renewing { xid, started, resend } => {
                let lease = self.lease.unwrap();
                if lease.rebind_at <= now {
                    self.state = State::Rebinding { xid: entropy as u32, started: now, resend: now };
                    return self.poll(now, entropy);
                }
                debug_assert!(resend <= now);
                self.state = State::Renewing {
                    xid,
                    started,
                    resend: now + ((lease.rebind_at - now) / 2).max(MIN_RETRANSMIT),
                };
                (None, Some(wire::build(self.mac, self.hostname.as_deref(), &Request {
                    xid,
                    message: Message::Request,
                    seconds: elapsed(now, started),
                    ciaddr: lease.address,
                    requested: None,
                    server: None,
                    destination: Some((lease.server_mac, lease.server)),
                })))
            }
            State::Rebinding { xid, started, .. } => {
                let lease = self.lease.unwrap();
                if lease.expires_at <= now {
                    return (self.lose(now), None);
                }
                self.state = State::Rebinding {
                    xid,
                    started,
                    resend: now + ((lease.expires_at - now) / 2).max(MIN_RETRANSMIT),
                };
                (None, Some(wire::build(self.mac, self.hostname.as_deref(), &Request {
                    xid,
                    message: Message::Request,
                    seconds: elapsed(now, started),
                    ciaddr: lease.address,
                    requested: None,
                    server: None,
                    destination: None,
                })))
            }
            State::Rebooting { xid, started, tries, .. } => {
                let lease = self.lease.unwrap();
                if lease.expires_at <= now {
                    return (self.lose(now), None);
                }
                if tries == REBOOT_TRIES {
                    // RFC 2131 section 3.2: with no answer it may go on using the lease until it ends.
                    self.state = State::Bound;
                    return (None, None);
                }
                self.state = State::Rebooting { xid, started, tries: tries + 1, resend: now + REBOOT_WAIT };
                (None, Some(wire::build(self.mac, self.hostname.as_deref(), &Request {
                    xid,
                    message: Message::Request,
                    seconds: elapsed(now, started),
                    ciaddr: [0; 4],
                    requested: Some(lease.address),
                    server: None,
                    destination: None,
                })))
            }
        }
    }
}
fn elapsed(now: u64, started: u64) -> u16 {
    ((now - started) / SECOND).min(u16::MAX as u64) as u16
}
#[cfg(test)]
mod tests;
