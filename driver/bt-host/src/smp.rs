//! The Security Manager Protocol as LE central (Vol 3 Part H): LE legacy pairing by Just Works or
//! Passkey Entry, and the key distribution that makes a bond.
//!
//! This is the pairing initiator's state machine without I/O. The host carries its PDUs over
//! L2CAP channel 6, starts link encryption when asked, and reports the result back. Our I/O
//! capability is DisplayOnly: a keyboard being paired gets a six-digit passkey to type, anything
//! without keys pairs by Just Works. LE Secure Connections is not offered yet.
//!
//! Values in PDUs are least significant byte first; [`crate::crypto`] takes them the other way.

use alloc::vec::Vec;

use crate::addr::{Address, AddressKind};
use crate::crypto::{c1, reversed, s1};

pub const CID: u16 = 0x0006;
/// A pairing with no PDU for this long has failed (§3.4).
pub const TIMEOUT_MS: u32 = 30_000;

mod code {
    pub const PAIRING_REQUEST: u8 = 0x01;
    pub const PAIRING_RESPONSE: u8 = 0x02;
    pub const PAIRING_CONFIRM: u8 = 0x03;
    pub const PAIRING_RANDOM: u8 = 0x04;
    pub const PAIRING_FAILED: u8 = 0x05;
    pub const ENCRYPTION_INFORMATION: u8 = 0x06;
    pub const CENTRAL_IDENTIFICATION: u8 = 0x07;
    pub const IDENTITY_INFORMATION: u8 = 0x08;
    pub const IDENTITY_ADDRESS_INFORMATION: u8 = 0x09;
    pub const SIGNING_INFORMATION: u8 = 0x0A;
    pub const SECURITY_REQUEST: u8 = 0x0B;
}

/// Pairing Failed reasons (§3.5.5) this side sends or reports.
pub mod reason {
    pub const PASSKEY_ENTRY_FAILED: u8 = 0x01;
    pub const CONFIRM_VALUE_FAILED: u8 = 0x04;
    pub const ENCRYPTION_KEY_SIZE: u8 = 0x06;
    pub const COMMAND_NOT_SUPPORTED: u8 = 0x07;
    pub const UNSPECIFIED: u8 = 0x08;
    pub const INVALID_PARAMETERS: u8 = 0x0A;
}

const IO_DISPLAY_ONLY: u8 = 0x00;
const IO_KEYBOARD_ONLY: u8 = 0x02;
const IO_KEYBOARD_DISPLAY: u8 = 0x04;
const AUTH_BONDING: u8 = 0x01;
const AUTH_MITM: u8 = 0x04;
const KEY_ENC: u8 = 0x01;
const KEY_ID: u8 = 0x02;
const KEY_SIGN: u8 = 0x04;
/// Pairing Request: DisplayOnly, no OOB, bonding with MITM protection where the peer can enter a
/// passkey, 16-byte keys; we distribute nothing and ask for the peer's LTK and identity.
const REQUEST: [u8; 7] = [code::PAIRING_REQUEST, IO_DISPLAY_ONLY, 0x00, AUTH_BONDING | AUTH_MITM, 16, 0x00, KEY_ENC | KEY_ID];

/// What a finished pairing leaves to store: enough to encrypt the link again and to recognise
/// the device under a new private address.
#[derive(Clone, Eq, PartialEq)]
pub struct Bond {
    /// The peer's long term key with its EDIV and Rand (LE_Enable_Encryption parameters).
    pub ltk: [u8; 16],
    pub ediv: u16,
    pub rand: [u8; 8],
    pub key_size: u8,
    /// Paired by passkey: protected against an active attacker.
    pub authenticated: bool,
    /// The peer's identity resolving key and identity address, if it sent them.
    pub irk: Option<[u8; 16]>,
    pub identity: Option<(AddressKind, Address)>,
}

impl core::fmt::Debug for Bond {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "Bond {{ key_size: {}, authenticated: {}, identity: {:?} }}", self.key_size, self.authenticated, self.identity)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Action {
    /// A PDU for L2CAP channel 6.
    Send(Vec<u8>),
    /// Show this number (0 to 999999, six digits); the user types it on the peer.
    DisplayPasskey(u32),
    /// Start encryption with this key, EDIV 0 and Rand 0 (LE_Enable_Encryption), then call
    /// [`Pairing::encrypted`].
    Encrypt([u8; 16]),
    Done(Bond),
    /// Pairing ended without a bond. The reason is ours or the peer's (§3.5.5).
    Failed(u8),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum State {
    Response,
    Confirm,
    Random,
    Encryption,
    Keys,
    Ended,
}

/// The two ends of the link as the pairing sees them.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Ends {
    pub own: (AddressKind, Address),
    pub peer: (AddressKind, Address),
}

pub struct Pairing {
    ends: Ends,
    state: State,
    random: [u8; 16],
    passkey: u32,
    tk: [u8; 16],
    authenticated: bool,
    response: [u8; 7],
    peer_confirm: [u8; 16],
    key_size: u8,
    /// Key distribution PDUs still expected from the peer, as key distribution bits.
    expect: u8,
    ltk: Option<[u8; 16]>,
    central: Option<(u16, [u8; 8])>,
    irk: Option<[u8; 16]>,
    identity: Option<(AddressKind, Address)>,
}

impl Pairing {
    /// Starts pairing. `random` is 16 fresh random bytes; `passkey` a fresh random number, used
    /// (modulo 1000000) only if the peer can enter one. Returns the request to send.
    pub fn start(ends: Ends, random: [u8; 16], passkey: u32) -> (Self, Vec<Action>) {
        let pairing = Pairing {
            ends,
            state: State::Response,
            random,
            passkey: passkey % 1_000_000,
            tk: [0; 16],
            authenticated: false,
            response: [0; 7],
            peer_confirm: [0; 16],
            key_size: 16,
            expect: 0,
            ltk: None,
            central: None,
            irk: None,
            identity: None,
        };
        (pairing, alloc::vec![Action::Send(REQUEST.to_vec())])
    }

    pub fn finished(&self) -> bool {
        self.state == State::Ended
    }

    fn fail(&mut self, reason: u8) -> Vec<Action> {
        self.state = State::Ended;
        alloc::vec![Action::Send(alloc::vec![code::PAIRING_FAILED, reason]), Action::Failed(reason)]
    }

    fn confirm(&self, random: &[u8; 16]) -> [u8; 16] {
        let (own, peer) = (self.ends.own, self.ends.peer);
        reversed(c1(
            &self.tk,
            &reversed(*random),
            &reversed(self.response),
            &reversed(REQUEST),
            own.0 as u8,
            &reversed(own.1.0),
            peer.0 as u8,
            &reversed(peer.1.0),
        ))
    }

    /// Takes one PDU from L2CAP channel 6.
    pub fn handle(&mut self, pdu: &[u8]) -> Vec<Action> {
        let Some((&code, body)) = pdu.split_first() else { return Vec::new() };
        if self.state == State::Ended {
            return Vec::new();
        }
        if code == code::PAIRING_FAILED {
            self.state = State::Ended;
            return alloc::vec![Action::Failed(body.first().copied().unwrap_or(reason::UNSPECIFIED))];
        }
        // The peer asking for security while we are already pairing needs no answer.
        if code == code::SECURITY_REQUEST {
            return Vec::new();
        }
        match (self.state, code) {
            (State::Response, code::PAIRING_RESPONSE) => {
                let Ok(response) = <[u8; 7]>::try_from(pdu) else { return self.fail(reason::INVALID_PARAMETERS) };
                let (io, oob, auth, key_size, initiator, responder) = (body[0], body[1], body[2], body[3], body[4], body[5]);
                // The responder may only clear distribution bits, and keys shorter than 16 bytes
                // are not accepted for an input device.
                if io > IO_KEYBOARD_DISPLAY || oob > 1 || initiator & !REQUEST[5] != 0 || responder & !REQUEST[6] != 0 {
                    return self.fail(reason::INVALID_PARAMETERS);
                }
                if key_size != 16 {
                    return self.fail(reason::ENCRYPTION_KEY_SIZE);
                }
                self.response = response;
                self.key_size = key_size;
                self.expect = responder;
                // §2.3.5.1: with our DisplayOnly, a peer with a keyboard enters the passkey we
                // show, if either side asked for MITM protection (we always do).
                let mut actions = Vec::new();
                if matches!(io, IO_KEYBOARD_ONLY | IO_KEYBOARD_DISPLAY) && (auth | REQUEST[3]) & AUTH_MITM != 0 {
                    self.authenticated = true;
                    self.tk[..4].copy_from_slice(&self.passkey.to_le_bytes());
                    // TK is the passkey as a 128-bit number; `tk` is kept most significant byte first.
                    self.tk = reversed(self.tk);
                    actions.push(Action::DisplayPasskey(self.passkey));
                }
                let mut confirm = alloc::vec![code::PAIRING_CONFIRM];
                confirm.extend_from_slice(&self.confirm(&self.random));
                actions.push(Action::Send(confirm));
                self.state = State::Confirm;
                actions
            }
            (State::Confirm, code::PAIRING_CONFIRM) => {
                let Ok(value) = <[u8; 16]>::try_from(body) else { return self.fail(reason::INVALID_PARAMETERS) };
                self.peer_confirm = value;
                let mut random = alloc::vec![code::PAIRING_RANDOM];
                random.extend_from_slice(&self.random);
                self.state = State::Random;
                alloc::vec![Action::Send(random)]
            }
            (State::Random, code::PAIRING_RANDOM) => {
                let Ok(peer_random) = <[u8; 16]>::try_from(body) else { return self.fail(reason::INVALID_PARAMETERS) };
                if self.confirm(&peer_random) != self.peer_confirm {
                    // A mistyped passkey ends here.
                    return self.fail(reason::CONFIRM_VALUE_FAILED);
                }
                let stk = reversed(s1(&self.tk, &reversed(peer_random), &reversed(self.random)));
                self.state = State::Encryption;
                alloc::vec![Action::Encrypt(stk)]
            }
            (State::Keys, code::ENCRYPTION_INFORMATION) if self.expect & KEY_ENC != 0 && self.ltk.is_none() => {
                let Ok(ltk) = <[u8; 16]>::try_from(body) else { return self.fail(reason::INVALID_PARAMETERS) };
                self.ltk = Some(ltk);
                Vec::new()
            }
            (State::Keys, code::CENTRAL_IDENTIFICATION) if self.ltk.is_some() && self.central.is_none() => {
                if body.len() != 10 {
                    return self.fail(reason::INVALID_PARAMETERS);
                }
                self.central = Some((u16::from_le_bytes([body[0], body[1]]), body[2..].try_into().unwrap_or([0; 8])));
                self.expect &= !KEY_ENC;
                self.keys_done()
            }
            (State::Keys, code::IDENTITY_INFORMATION) if self.expect & KEY_ID != 0 && self.irk.is_none() => {
                let Ok(irk) = <[u8; 16]>::try_from(body) else { return self.fail(reason::INVALID_PARAMETERS) };
                self.irk = Some(irk);
                Vec::new()
            }
            (State::Keys, code::IDENTITY_ADDRESS_INFORMATION) if self.irk.is_some() && self.identity.is_none() => {
                if body.len() != 7 || body[0] > 1 {
                    return self.fail(reason::INVALID_PARAMETERS);
                }
                let kind = if body[0] == 0 { AddressKind::Public } else { AddressKind::Random };
                self.identity = Some((kind, Address(body[1..].try_into().unwrap_or([0; 6]))));
                self.expect &= !KEY_ID;
                self.keys_done()
            }
            (State::Keys, code::SIGNING_INFORMATION) if self.expect & KEY_SIGN != 0 => self.fail(reason::INVALID_PARAMETERS),
            // Anything else is out of sequence or not ours to answer.
            _ => self.fail(if code > code::SECURITY_REQUEST { reason::COMMAND_NOT_SUPPORTED } else { reason::UNSPECIFIED }),
        }
    }

    fn keys_done(&mut self) -> Vec<Action> {
        if self.expect != 0 {
            return Vec::new();
        }
        self.state = State::Ended;
        match (self.ltk, self.central) {
            (Some(ltk), Some((ediv, rand))) => alloc::vec![Action::Done(Bond {
                ltk,
                ediv,
                rand,
                key_size: self.key_size,
                authenticated: self.authenticated,
                irk: self.irk,
                identity: self.identity,
            })],
            // Without the peer's LTK there is nothing to reconnect with: not a bond.
            _ => alloc::vec![Action::Failed(reason::UNSPECIFIED)],
        }
    }

    /// The link's encryption with the short term key started (`true`) or failed.
    pub fn encrypted(&mut self, ok: bool) -> Vec<Action> {
        if self.state != State::Encryption {
            return Vec::new();
        }
        if !ok {
            self.state = State::Ended;
            return alloc::vec![Action::Failed(reason::UNSPECIFIED)];
        }
        // The peer now sends its keys; we have none to send after them.
        self.state = State::Keys;
        self.keys_done()
    }

    /// [`TIMEOUT_MS`] passed without progress.
    pub fn timed_out(&mut self) -> Vec<Action> {
        if self.state == State::Ended {
            return Vec::new();
        }
        self.state = State::Ended;
        alloc::vec![Action::Failed(reason::UNSPECIFIED)]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    const ENDS: Ends = Ends {
        own: (AddressKind::Random, Address([0xA6, 0xA5, 0xA4, 0xA3, 0xA2, 0xA1])),
        peer: (AddressKind::Public, Address([0xB6, 0xB5, 0xB4, 0xB3, 0xB2, 0xB1])),
    };
    const MRAND: [u8; 16] = [0xE0, 0x2E, 0x70, 0xC6, 0x4E, 0x27, 0x88, 0x63, 0x0E, 0x6F, 0xAD, 0x56, 0x21, 0xD5, 0x83, 0x57];
    const SRAND: [u8; 16] = [0x11; 16];

    /// A responder written from the specification's side of the exchange.
    struct Peer {
        response: [u8; 7],
        tk: [u8; 16],
    }
    impl Peer {
        fn new(io: u8, keys: u8, passkey: u32) -> Self {
            let mut tk = [0u8; 16];
            tk[12..].copy_from_slice(&passkey.to_be_bytes());
            Peer { response: [0x02, io, 0, 0x05, 16, 0, keys], tk }
        }
        fn confirm(&self, random: &[u8; 16]) -> [u8; 16] {
            reversed(c1(
                &self.tk,
                &reversed(*random),
                &reversed(self.response),
                &reversed(REQUEST),
                1,
                &reversed(ENDS.own.1.0),
                0,
                &reversed(ENDS.peer.1.0),
            ))
        }
        fn stk(&self, initiator_random: &[u8; 16]) -> [u8; 16] {
            reversed(s1(&self.tk, &reversed(SRAND), &reversed(*initiator_random)))
        }
    }

    fn pdu(code: u8, body: &[u8]) -> Vec<u8> {
        let mut v = vec![code];
        v.extend_from_slice(body);
        v
    }

    /// Runs the exchange up to the Encrypt action and returns it with the pairing.
    fn to_encryption(peer: &Peer, passkey: u32) -> (Pairing, Vec<Action>) {
        let (mut p, first) = Pairing::start(ENDS, MRAND, passkey);
        assert_eq!(first, [Action::Send(vec![0x01, 0x00, 0x00, 0x05, 16, 0x00, 0x03])]);
        let after_response = p.handle(&peer.response);
        // Our confirm value is what the responder computes for our random.
        let Some(Action::Send(confirm)) = after_response.last() else { panic!() };
        assert_eq!(confirm[1..], peer.confirm(&MRAND));
        assert_eq!(p.handle(&pdu(0x03, &peer.confirm(&SRAND))), [Action::Send(pdu(0x04, &MRAND))]);
        let actions = p.handle(&pdu(0x04, &SRAND));
        (p, actions)
    }

    #[test]
    fn sample_data_confirm_value() {
        // The specification's c1 sample (§2.2.3) through the PDU byte order: the same addresses,
        // random and commands give the same confirm value, least significant byte first.
        let (mut p, _) = Pairing::start(ENDS, MRAND, 0);
        p.response = [0x02, 0x03, 0x00, 0x00, 0x08, 0x00, 0x05];
        let mut request = REQUEST;
        request.copy_from_slice(&[0x01, 0x01, 0x00, 0x00, 0x10, 0x07, 0x07]);
        let value = reversed(c1(
            &[0; 16],
            &reversed(MRAND),
            &reversed(p.response),
            &reversed(request),
            1,
            &reversed(ENDS.own.1.0),
            0,
            &reversed(ENDS.peer.1.0),
        ));
        assert_eq!(value[15], 0x1E);
        assert_eq!(value[0], 0x86);
    }

    #[test]
    fn just_works_with_a_mouse_bonds_unauthenticated() {
        let peer = Peer::new(0x03, 0x03, 0);
        let (mut p, actions) = to_encryption(&peer, 424_242);
        assert_eq!(actions, [Action::Encrypt(peer.stk(&MRAND))]);
        assert_eq!(p.encrypted(true), []);
        assert_eq!(p.handle(&pdu(0x06, &[7; 16])), []);
        assert_eq!(p.handle(&pdu(0x07, &[0x34, 0x12, 1, 2, 3, 4, 5, 6, 7, 8])), []);
        assert_eq!(p.handle(&pdu(0x08, &[9; 16])), []);
        let done = p.handle(&pdu(0x09, &[0, 0xB6, 0xB5, 0xB4, 0xB3, 0xB2, 0xB1]));
        let [Action::Done(bond)] = done.as_slice() else { panic!("{done:?}") };
        assert_eq!((bond.ltk, bond.ediv, bond.rand), ([7; 16], 0x1234, [1, 2, 3, 4, 5, 6, 7, 8]));
        assert_eq!((bond.irk, bond.identity), (Some([9; 16]), Some(ENDS.peer)));
        assert!(!bond.authenticated && p.finished());
        // No key shows in debug output.
        assert!(!alloc::format!("{bond:?}").contains("7, 7"));
        assert_eq!(p.handle(&pdu(0x06, &[7; 16])), []);
    }

    #[test]
    fn a_keyboard_types_the_displayed_passkey() {
        let peer = Peer::new(0x02, 0x01, 123_456);
        let (mut p, first) = Pairing::start(ENDS, MRAND, 5_123_456);
        assert_eq!(first.len(), 1);
        let actions = p.handle(&peer.response);
        assert_eq!(actions[0], Action::DisplayPasskey(123_456));
        let Action::Send(confirm) = &actions[1] else { panic!() };
        assert_eq!(confirm[1..], peer.confirm(&MRAND));
        p.handle(&pdu(0x03, &peer.confirm(&SRAND)));
        assert_eq!(p.handle(&pdu(0x04, &SRAND)), [Action::Encrypt(peer.stk(&MRAND))]);
        p.encrypted(true);
        p.handle(&pdu(0x06, &[3; 16]));
        // Only the encryption key was negotiated, so the bond is complete here.
        let done = p.handle(&pdu(0x07, &[0; 10]));
        assert!(matches!(done.as_slice(), [Action::Done(b)] if b.authenticated && b.irk.is_none()));
    }

    #[test]
    fn a_mistyped_passkey_fails_at_the_confirm_check() {
        let peer = Peer::new(0x02, 0x01, 654_321);
        let (mut p, _) = Pairing::start(ENDS, MRAND, 123_456);
        p.handle(&peer.response);
        p.handle(&pdu(0x03, &peer.confirm(&SRAND)));
        assert_eq!(p.handle(&pdu(0x04, &SRAND)), [Action::Send(vec![0x05, 0x04]), Action::Failed(0x04)]);
        assert!(p.finished());
    }

    #[test]
    fn refusals_and_bad_pdus_end_the_pairing() {
        let peer = Peer::new(0x03, 0x03, 0);
        // The peer refuses.
        let (mut p, _) = Pairing::start(ENDS, MRAND, 0);
        assert_eq!(p.handle(&[0x05, 0x05]), [Action::Failed(0x05)]);
        // Short keys, extra key distribution bits, wrong lengths, out of sequence, unknown code.
        for (bad, reason) in [
            (vec![0x02, 0x03, 0, 0x01, 7, 0, 0x01], 0x06),
            (vec![0x02, 0x03, 0, 0x01, 16, 0x01, 0x01], 0x0A),
            (vec![0x02, 0x03, 0, 0x01, 16, 0, 0x07], 0x0A),
            (vec![0x02, 0x03, 0, 0x01, 16, 0], 0x0A),
            (vec![0x02, 0x09, 0, 0x01, 16, 0, 0x01], 0x0A),
            (vec![0x03; 17], 0x08),
            (vec![0x0E, 0], 0x07),
        ] {
            let (mut p, _) = Pairing::start(ENDS, MRAND, 0);
            assert_eq!(p.handle(&bad), [Action::Send(vec![0x05, reason]), Action::Failed(reason)], "{bad:02x?}");
        }
        // A security request mid-pairing is ignored; an empty PDU too.
        let (mut p, _) = Pairing::start(ENDS, MRAND, 0);
        assert_eq!(p.handle(&[0x0B, 0x01]), []);
        assert_eq!(p.handle(&[]), []);
        // Encryption that does not start, and silence.
        let (mut p, _) = to_encryption(&peer, 0);
        assert_eq!(p.encrypted(false), [Action::Failed(0x08)]);
        let (mut p, _) = to_encryption(&peer, 0);
        assert_eq!(p.timed_out(), [Action::Failed(0x08)]);
        assert_eq!(p.timed_out(), []);
        // Keys out of order: the central identification before any LTK.
        let (mut p, _) = to_encryption(&peer, 0);
        p.encrypted(true);
        assert_eq!(p.handle(&pdu(0x07, &[0; 10])), [Action::Send(vec![0x05, 0x08]), Action::Failed(0x08)]);
        // A peer that distributes nothing leaves no bond.
        let none = Peer::new(0x03, 0x00, 0);
        let (mut p, _) = to_encryption(&none, 0);
        assert_eq!(p.encrypted(true), [Action::Failed(0x08)]);
    }
}
