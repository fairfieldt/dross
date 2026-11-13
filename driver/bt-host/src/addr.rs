//! Device addresses (Vol 6 Part B §1.3; Vol 2 Part B §1.2 for the public address).

/// A 48-bit device address in HCI wire order: byte 0 is the least significant.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Address(pub [u8; 6]);

impl Address {
    /// From the order addresses are usually written in (`C0:11:22:33:44:55` is `[0xC0, 0x11, ...]`).
    pub const fn from_be_bytes(b: [u8; 6]) -> Self {
        Address([b[5], b[4], b[3], b[2], b[1], b[0]])
    }

    /// A random static address made from six caller-supplied random bytes (Vol 6 Part B §1.3.2.1):
    /// the two most significant bits are set to 0b11, and the remaining 46 random bits must be
    /// neither all zeros nor all ones. Returns `None` for those two cases; draw new bytes.
    pub fn random_static(random: [u8; 6]) -> Option<Self> {
        let mut b = random;
        b[5] |= 0xC0;
        let a = Address(b);
        a.is_random_static().then_some(a)
    }

    /// True if the top two bits are 0b11 and the 46 random bits are not all equal.
    pub fn is_random_static(&self) -> bool {
        let b = &self.0;
        if b[5] & 0xC0 != 0xC0 {
            return false;
        }
        let zeros = b[..5].iter().all(|&x| x == 0) && b[5] & 0x3F == 0;
        let ones = b[..5].iter().all(|&x| x == 0xFF) && b[5] & 0x3F == 0x3F;
        !zeros && !ones
    }
}

/// Peer and own address types as HCI encodes them for LE (Vol 4 Part E §7.8.12).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum AddressKind {
    Public = 0x00,
    Random = 0x01,
}

impl AddressKind {
    /// Whether an HCI address type byte names this kind. Types 0x02 and 0x03 (identity addresses
    /// resolved by the controller) count as public and random.
    pub fn matches(self, address_type: u8) -> bool {
        address_type & 0x01 == self as u8
    }
}

/// A known peer: the user's own device, the only remote address this crate keeps or returns.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Peer {
    pub kind: AddressKind,
    pub address: Address,
}

impl Peer {
    pub(crate) fn matches(&self, address_type: u8, address: &[u8; 6]) -> bool {
        self.kind.matches(address_type) && self.address.0 == *address
    }
}
