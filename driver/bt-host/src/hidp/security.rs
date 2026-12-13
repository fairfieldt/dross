//! Host-side ordering for legacy PIN authentication on **one selected ACL link**. The controller
//! derives the combination key, authenticates the peer and encrypts the air link. No local cipher,
//! fixed PIN, automatic downgrade, or "bond" on Link_Key_Notification alone. Callers must route
//! HCI events by address (PIN/key requests) or handle (authentication/encryption); a new connection
//! needs a new `Security`, including when the controller reuses a handle.

use crate::{Address, Error};
use alloc::vec::Vec;

/// A six-decimal-digit keyboard PIN selected by the host. Caller supplies a fresh CSPRNG draw.
/// Rejection sampling: retry with another draw for the short last interval, never substitute time.
pub fn display_pin(random: u32) -> Option<u32> {
    (random < u32::MAX - u32::MAX % 1_000_000).then_some(random % 1_000_000)
}

/// HCI command packets; never Debug-print them, even in the simulated controller.
fn command(op: u16, parameters: &[u8]) -> Vec<u8> {
    let mut packet = Vec::with_capacity(3 + parameters.len());
    packet.extend(op.to_le_bytes());
    packet.push(parameters.len() as u8);
    packet.extend(parameters);
    packet
}

pub fn reject_pin(peer: Address) -> Vec<u8> {
    command(0x040e, &peer.0)
}
pub fn reject_key(peer: Address) -> Vec<u8> {
    command(0x040c, &peer.0)
}

enum Proof {
    /// A PIN explicitly authorized by the local user. Cleared once sent; no second PIN attempt.
    New { pin: Option<u32>, answered: bool, key: Option<[u8; 16]> },
    /// The owner's private store authorized *this peer*. No fallback to PIN on bad/missing key.
    Stored { key: [u8; 16], answered: bool },
}

pub struct Security {
    peer: Address,
    handle: u16,
    proof: Proof,
    authenticated: bool,
    encrypted: bool,
    expired: bool,
    until: u64,
}

impl Security {
    pub fn pair(peer: Address, handle: u16, pin: u32, now_ms: u64) -> Result<Self, Error> {
        if pin >= 1_000_000 || handle > 0xeff {
            return Err(Error::Malformed);
        }
        Ok(Self::new(peer, handle, Proof::New { pin: Some(pin), answered: false, key: None }, now_ms))
    }

    pub fn reconnect(peer: Address, handle: u16, key: [u8; 16], now_ms: u64) -> Result<Self, Error> {
        if key == [0; 16] || handle > 0xeff {
            return Err(Error::Malformed);
        }
        Ok(Self::new(peer, handle, Proof::Stored { key, answered: false }, now_ms))
    }

    fn new(peer: Address, handle: u16, proof: Proof, now_ms: u64) -> Self {
        Self {
            peer,
            handle,
            proof,
            authenticated: false,
            encrypted: false,
            expired: false,
            until: now_ms.saturating_add(60_000),
        }
    }

    pub fn request_authentication(&self) -> Vec<u8> {
        command(0x0411, &self.handle.to_le_bytes())
    }

    pub fn pin_request(&mut self, peer: Address) -> Vec<u8> {
        if !self.expired
            && peer == self.peer
            && let Proof::New { pin, answered, .. } = &mut self.proof
            && let Some(mut value) = pin.take()
        {
            let mut p = [0; 23];
            p[..6].copy_from_slice(&peer.0);
            p[6] = 6;
            for byte in p[7..13].iter_mut().rev() {
                *byte = b'0' + (value % 10) as u8;
                value /= 10;
            }
            *answered = true;
            return command(0x040d, &p);
        }
        reject_pin(peer)
    }

    pub fn key_request(&mut self, peer: Address) -> Vec<u8> {
        if !self.expired
            && peer == self.peer
            && let Proof::Stored { key, answered } = &mut self.proof
        {
            let mut p = [0; 22];
            p[..6].copy_from_slice(&peer.0);
            p[6..].copy_from_slice(key);
            *answered = true;
            return command(0x040b, &p);
        }
        reject_key(peer)
    }

    /// Only a newly generated combination key (type 0), not unit, debug, or changed keys.
    pub fn notification(&mut self, peer: Address, kind: u8, notified: [u8; 16]) -> Result<(), Error> {
        if peer != self.peer {
            return Ok(());
        }
        if !self.expired
            && kind == 0
            && notified != [0; 16]
            && let Proof::New { answered: true, key, .. } = &mut self.proof
            && key.is_none()
        {
            *key = Some(notified);
            return Ok(());
        }
        self.fail()
    }

    pub fn authenticated(&mut self, handle: u16, status: u8) -> Result<Option<Vec<u8>>, Error> {
        if handle != self.handle {
            return Ok(None);
        }
        // Refuse authentication using an unknown key cached by the controller itself.
        let answered = match self.proof {
            Proof::New { answered, .. } | Proof::Stored { answered, .. } => answered,
        };
        if self.expired || !answered || status != 0 {
            return self.fail();
        }
        self.authenticated = true;
        let [a, b] = handle.to_le_bytes();
        Ok(Some(command(0x0413, &[a, b, 1])))
    }

    pub fn encryption(&mut self, handle: u16, status: u8, enabled: u8) -> Result<(), Error> {
        if handle != self.handle {
            return Ok(());
        }
        if self.expired || !self.authenticated || status != 0 || enabled != 1 {
            return self.fail();
        }
        self.encrypted = true;
        Ok(())
    }

    pub fn allowed(&self) -> bool {
        !self.expired && self.authenticated && self.encrypted && !matches!(self.proof, Proof::New { key: None, .. })
    }

    /// Only promote after HIDP boot mode also succeeded. The caller commits with the peer's
    /// role, and must not authorize a future connection if the private save failed.
    pub fn new_key(&self) -> Option<[u8; 16]> {
        match self.proof {
            Proof::New { key, .. } if self.allowed() => key,
            _ => None,
        }
    }

    pub fn tick(&mut self, now_ms: u64) -> Result<(), Error> {
        if self.expired || (!self.allowed() && now_ms >= self.until) {
            return self.fail();
        }
        Ok(())
    }

    fn fail<T>(&mut self) -> Result<T, Error> {
        self.expired = true;
        self.authenticated = false;
        self.encrypted = false;
        self.proof = Proof::New { pin: None, answered: false, key: None };
        Err(Error::NotConnected)
    }
}
