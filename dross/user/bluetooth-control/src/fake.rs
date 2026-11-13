//! A backend with fixed nearby devices, for VMs and tests. Discovery
//! completes on the next call; a keyboard pairs by passkey entry, a mouse
//! pairs at once, and a phone asks for a numeric comparison.
use crate::{service::Backend, *};
use alloc::vec::Vec;

fn device(last: u8, transport: Transport, flags: u8, appearance: u16, class: u32, name: &str) -> Device {
    Device {
        id: DeviceId { transport, address_type: (transport == Transport::Le) as u8, address: [last, 0x10, 0x20, 0x30, 0x40, 0xC0] },
        flags,
        rssi: Some(-40 - last as i8),
        appearance,
        class,
        name: Name::new(name),
    }
}

pub struct Fake {
    power: Power,
    nearby: Vec<Device>,
    found: Vec<Device>,
    state: DiscoveryState,
    paired: Vec<Device>,
    pairing: Pairing,
}
impl Default for Fake {
    fn default() -> Self {
        let both = flag::CONNECTABLE | flag::INPUT;
        Self {
            power: Power::On,
            nearby: alloc::vec![
                device(1, Transport::Le, both, 0x03C1, 0, "Fake Keyboard"),
                device(2, Transport::Le, both, 0x03C2, 0, "Fake Mouse"),
                device(3, Transport::Classic, flag::CONNECTABLE, 0, 0x5A020C, "Fake Phone"),
                device(4, Transport::Le, 0, 0, 0, ""),
            ],
            found: Vec::new(),
            state: DiscoveryState::Idle,
            paired: Vec::new(),
            pairing: Pairing::IDLE,
        }
    }
}
impl Fake {
    /// The passkey the fake keyboard asks for.
    pub const PASSKEY: u32 = 123_456;
    fn on(&self) -> Result<()> {
        if self.power == Power::On { Ok(()) } else { Err(Error::BadState) }
    }
    fn finish(&mut self, id: DeviceId) {
        if let Some(found) = self.nearby.iter().find(|d| d.id == id) {
            let mut device = *found;
            device.flags |= flag::PAIRED | flag::CONNECTED;
            device.rssi = None;
            self.paired.push(device);
        }
        self.pairing = Pairing { state: PairingState::Paired, device: Some(id), passkey: None };
    }
    /// The user typed the passkey on the fake keyboard.
    pub fn type_passkey(&mut self) {
        if let (PairingState::DisplayPasskey, Some(id)) = (self.pairing.state, self.pairing.device) {
            self.finish(id);
        }
    }
}
impl Backend for Fake {
    fn description(&self) -> Description {
        Description { backend: BackendKind::Fake, readiness: Readiness::Ready, operations: operation::ALL, transports: transports::ALL }
    }
    fn power(&self) -> Power {
        self.power
    }
    fn address(&self) -> Option<[u8; 6]> {
        Some([0xFE, 0xCA, 0x01, 0x02, 0x03, 0x04])
    }
    fn set_power(&mut self, on: bool, _now: u64) -> Result<()> {
        self.power = if on { Power::On } else { Power::Off };
        if !on {
            self.found.clear();
            self.state = DiscoveryState::Idle;
            self.pairing = Pairing::IDLE;
            for d in &mut self.paired {
                d.flags &= !flag::CONNECTED;
            }
        }
        Ok(())
    }
    fn start_discovery(&mut self, _now: u64) -> Result<()> {
        self.on()?;
        self.found = self.nearby.clone();
        for d in &mut self.found {
            if let Some(p) = self.paired.iter().find(|p| p.id == d.id) {
                d.flags |= p.flags & (flag::PAIRED | flag::CONNECTED);
            }
        }
        self.state = DiscoveryState::Complete;
        Ok(())
    }
    fn discovery(&self) -> (DiscoveryState, &[Device]) {
        (self.state, &self.found)
    }
    fn pair(&mut self, id: DeviceId, _now: u64) -> Result<()> {
        self.on()?;
        if matches!(self.pairing.state, PairingState::InProgress | PairingState::DisplayPasskey | PairingState::ConfirmPasskey) {
            return Err(Error::WouldBlock);
        }
        if self.paired.len() == MAX_PAIRED {
            return Err(Error::Limit);
        }
        let Some(found) = self.nearby.iter().find(|d| d.id == id) else { return Err(Error::Unavailable) };
        if found.flags & flag::CONNECTABLE == 0 || self.paired.iter().any(|d| d.id == id) {
            return Err(Error::BadState);
        }
        match (found.id.transport, found.appearance) {
            (Transport::Le, 0x03C1) => {
                self.pairing = Pairing { state: PairingState::DisplayPasskey, device: Some(id), passkey: Some(Self::PASSKEY) }
            }
            (Transport::Classic, _) => {
                self.pairing = Pairing { state: PairingState::ConfirmPasskey, device: Some(id), passkey: Some(42) }
            }
            _ => self.finish(id),
        }
        Ok(())
    }
    fn pairing(&self) -> Pairing {
        self.pairing
    }
    fn confirm(&mut self, accept: bool, _now: u64) -> Result<()> {
        match (self.pairing.state, self.pairing.device) {
            (PairingState::ConfirmPasskey, Some(id)) if accept => self.finish(id),
            (PairingState::ConfirmPasskey | PairingState::DisplayPasskey, Some(id)) if !accept => {
                self.pairing = Pairing { state: PairingState::Failed, device: Some(id), passkey: None }
            }
            _ => return Err(Error::BadState),
        }
        Ok(())
    }
    fn connect(&mut self, id: DeviceId, _now: u64) -> Result<()> {
        self.on()?;
        let device = self.paired.iter_mut().find(|d| d.id == id).ok_or(Error::BadState)?;
        device.flags |= flag::CONNECTED;
        Ok(())
    }
    fn disconnect(&mut self, id: DeviceId, _now: u64) -> Result<()> {
        let device = self.paired.iter_mut().find(|d| d.id == id).ok_or(Error::BadState)?;
        device.flags &= !flag::CONNECTED;
        Ok(())
    }
    fn forget(&mut self, id: DeviceId) -> Result<()> {
        let at = self.paired.iter().position(|d| d.id == id).ok_or(Error::BadState)?;
        self.paired.remove(at);
        if self.pairing.device == Some(id) {
            self.pairing = Pairing::IDLE;
        }
        Ok(())
    }
    fn devices(&self) -> Vec<Device> {
        self.paired.clone()
    }
}
