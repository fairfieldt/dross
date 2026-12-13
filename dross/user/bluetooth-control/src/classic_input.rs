//! Opt-in classic boot input for a pre-LE controller. The store and seat are explicit owner
//! capabilities. Pair only the *selected* discoverable keyboard/combo; a host-generated PIN
//! can't be entered on a mouse-only peripheral. Returners require a stored combination key.
use crate::host::Input;
use crate::{
    hid_links::{self, Bond, Store},
    *,
};
use alloc::{collections::VecDeque, rc::Rc, vec::Vec};
use bt_host::{
    Address,
    hci::{Command, Event, PacketType},
    hidp::{
        self, Device as Role,
        session::{Credential, Session},
    },
    host::ControllerInfo,
};
use core::cell::RefCell;

pub type Storage = Rc<RefCell<dyn Store>>;
struct Active {
    device: Device,
    session: Session,
    committed: bool,
}
pub(crate) struct Profile {
    store: Storage,
    bonds: Vec<Bond>,
    buffers: (u16, u16),
    active: Option<Active>,
    pending: VecDeque<Vec<u8>>,
    held: Vec<DeviceId>,
    listening: bool,
    pub pairing: Pairing,
    pub input: Vec<Input>,
}

impl Profile {
    pub fn open(store: Storage, info: ControllerInfo) -> Option<Self> {
        if info.le
            || info.acl_length < 27
            || info.acl_packets == 0
            || !info.features.is_some_and(|f| {
                bt_host::hci::feature::has(&f, bt_host::hci::feature::ENCRYPTION)
                    && !bt_host::hci::feature::has(&f, bt_host::hci::feature::SECURE_SIMPLE_PAIRING)
            })
        {
            return None;
        }
        let bonds = store.borrow_mut().load().ok()?;
        let mut p = Self {
            store,
            bonds,
            buffers: (info.acl_length, info.acl_packets),
            active: None,
            pending: VecDeque::new(),
            held: Vec::new(),
            listening: false,
            pairing: Pairing::IDLE,
            input: Vec::new(),
        };
        p.listen();
        Some(p)
    }
    fn listen(&mut self) {
        let on = self.bonds.iter().any(|b| !self.held.contains(&b.device.id));
        if self.listening != on {
            self.listening = on;
            self.enqueue(
                Command::WriteScanEnable {
                    page: on,
                    inquiry: false,
                }
                .encode(),
            );
        }
    }
    fn enqueue(&mut self, c: Vec<u8>) {
        if self.pending.len() < 16 {
            self.pending.push_back(c)
        }
    }
    pub fn busy(&self) -> bool {
        self.active.is_some() || !self.pending.is_empty()
    }
    pub fn available(&self, d: &Device) -> bool {
        matches!(Role::from_class(d.class), Some(Role::Keyboard | Role::Combo))
            && !self.bonds.iter().any(|b| b.device.id == d.id)
    }
    pub fn devices(&self) -> Vec<Device> {
        self.bonds
            .iter()
            .map(|b| {
                let mut d = b.device;
                if self.active.as_ref().is_some_and(|a| a.committed && a.device.id == d.id) {
                    d.flags |= flag::CONNECTED
                }
                if !self.held.contains(&d.id) {
                    d.flags |= flag::RECONNECTS
                }
                d
            })
            .collect()
    }
    fn start(&mut self, d: Device, credential: Credential, incoming: bool, ms: u64) -> Result<()> {
        if self.active.is_some() {
            return Err(Error::WouldBlock);
        }
        let role = Role::from_class(d.class).ok_or(Error::Unsupported)?;
        let session = Session::start(
            Address(d.id.address),
            role,
            credential,
            incoming,
            self.buffers.0,
            self.buffers.1,
            ms,
        )
        .map_err(|_| Error::BadState)?;
        self.active = Some(Active {
            device: d,
            session,
            committed: false,
        });
        Ok(())
    }
    pub fn pair(&mut self, d: Device, pin: u32, ms: u64) -> Result<()> {
        if !self.available(&d) {
            return Err(Error::Unsupported);
        }
        if self.bonds.len() >= hid_links::MAX {
            return Err(Error::Limit);
        }
        self.start(d, Credential::Display(pin), false, ms)?;
        self.pairing = Pairing {
            device: Some(d.id),
            passkey: Some(pin),
            state: PairingState::DisplayPasskey,
        };
        Ok(())
    }
    pub fn connect(&mut self, id: DeviceId, ms: u64) -> Result<()> {
        let b = self.bonds.iter().find(|b| b.device.id == id).ok_or(Error::BadState)?;
        self.start(b.device, Credential::Stored(b.key), false, ms)?;
        self.held.retain(|h| *h != id);
        self.listen();
        Ok(())
    }
    pub fn disconnect(&mut self, id: DeviceId) -> Result<()> {
        if !self.active.as_ref().is_some_and(|a| a.device.id == id) {
            return Err(Error::BadState);
        }
        if !self.held.contains(&id) {
            self.held.push(id)
        }
        self.end(true);
        self.listen();
        Ok(())
    }
    pub fn forget(&mut self, id: DeviceId) -> Result<()> {
        if !self.bonds.iter().any(|b| b.device.id == id) {
            return Err(Error::BadState);
        }
        let next: Vec<_> = self.bonds.iter().filter(|b| b.device.id != id).cloned().collect();
        self.store.borrow_mut().save(&next)?;
        self.bonds = next;
        if self.active.as_ref().is_some_and(|a| a.device.id == id) {
            self.end(true)
        }
        self.held.retain(|h| *h != id);
        self.listen();
        if self.pairing.device == Some(id) {
            self.pairing = Pairing::IDLE
        }
        Ok(())
    }

    pub fn end(&mut self, disconnect: bool) {
        let Some(a) = self.active.take() else { return };
        self.input.clear();
        if a.committed {
            self.input.push(Input::Keyboard([0; 8]));
            self.input.push(Input::Mouse {
                buttons: 0,
                dx: 0,
                dy: 0,
                wheel: 0,
            });
        }
        if self.pairing.device == Some(a.device.id) && !a.committed {
            self.pairing = Pairing {
                device: Some(a.device.id),
                state: PairingState::Failed,
                passkey: None,
            };
        }
        if disconnect && let Some(h) = a.session.handle() {
            self.enqueue(
                Command::Disconnect {
                    handle: h,
                    reason: 0x13,
                }
                .encode(),
            )
        }
    }
    pub fn tick(&mut self, ms: u64) {
        if self.active.as_mut().is_some_and(|a| a.session.tick(ms).is_err()) {
            self.end(true)
        }
    }
    pub fn command(&mut self, ms: u64) -> Option<Vec<u8>> {
        self.pending
            .pop_front()
            .or_else(|| self.active.as_mut()?.session.command(ms))
    }
    pub fn acl(&mut self) -> Option<Vec<u8>> {
        self.active.as_mut()?.session.acl()
    }
    pub fn receive(&mut self, kind: PacketType, p: &[u8], ms: u64, idle: bool) {
        if kind == PacketType::Event
            && let Ok(event) = Event::parse(p)
        {
            match event {
                Event::ConnectionRequest { peer, link_type } => {
                    if idle
                        && self.active.is_none()
                        && link_type == 1
                        && let Some(b) = self
                            .bonds
                            .iter()
                            .find(|b| b.device.id.address == peer.0 && !self.held.contains(&b.device.id))
                        && self.start(b.device, Credential::Stored(b.key), true, ms).is_ok()
                    {
                        return;
                    }
                    self.enqueue(Command::RejectConnectionRequest { peer, reason: 0x0f }.encode());
                    return;
                }
                Event::ConnectionComplete {
                    status: 0,
                    handle,
                    peer,
                    ..
                } if !self.active.as_ref().is_some_and(|a| a.device.id.address == peer.0) => {
                    self.enqueue(Command::Disconnect { handle, reason: 0x13 }.encode());
                    return;
                }
                Event::LinkKeyRequest { peer } if self.active.is_none() => {
                    self.enqueue(hidp::security::reject_key(peer));
                    return;
                }
                Event::DisconnectionComplete { handle, .. }
                    if self.active.as_ref().is_some_and(|a| a.session.handle() == Some(handle)) =>
                {
                    self.end(false);
                    return;
                }
                _ => {}
            }
        }
        let Some(a) = &mut self.active else {
            if kind == PacketType::Event && p.len() == 8 && p[..2] == [0x16, 6] {
                self.enqueue(hidp::security::reject_pin(Address(p[2..].try_into().unwrap())));
            }
            return;
        };
        let input = match a.session.receive(kind, p, ms) {
            Ok(report) => report,
            Err(_) => {
                // A virtual-cable unplug revokes the association, unlike an ordinary out-of-range
                // disconnect. Only reachable from this authenticated peer's configured control CID.
                let unplug = (a.committed && a.session.unplugged()).then_some(a.device.id);
                self.end(true);
                if let Some(id) = unplug {
                    if !self.held.contains(&id) { self.held.push(id); }
                    self.listen();
                    // On store failure, stay disconnected and held. Keep the row so Forget can retry.
                    let _ = self.forget(id);
                }
                return;
            }
        };
        if !a.committed && a.session.ready() {
            if let Some(key) = a.session.new_key() {
                let Ok(b) = Bond::new(a.device, key) else {
                    self.end(true);
                    return;
                };
                let mut next = self.bonds.clone();
                next.push(b);
                let saved = self.store.borrow_mut().save(&next).is_ok();
                if !saved {
                    self.end(true);
                    return;
                }
                self.bonds = next;
                self.pairing = Pairing {
                    state: PairingState::Paired,
                    device: Some(a.device.id),
                    passkey: None,
                };
            }
            a.committed = true;
            self.listen();
        }
        match input {
            Some(hidp::Input::Keyboard(keys)) => self.input.push(Input::Keyboard(keys)),
            Some(hidp::Input::Mouse { buttons, dx, dy, wheel }) => {
                self.input.push(Input::Mouse { buttons, dx, dy, wheel })
            }
            None => {}
        }
    }
}
