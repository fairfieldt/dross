//! Exact public OOS11.1.2.2 WLAN user-PD input. No staging address or auth claim.
//! SHA source/provenance: WLAN-PREREQUISITES.md and TFTP123-PROPOSAL.md.
use crate::{Error, Result};
use sha2::{Digest, Sha256};
pub const LOGICAL_BYTES: u64 = 3035876;
pub const MODULE_BYTES: u64 = 3039232;
pub const SHA256: [u8; 32] = [
    0x6c, 0x14, 0x90, 0xcd, 0x0a, 0xf1, 0x90, 0xf6, 0x16, 0x22, 0xff, 0xba, 0x6a, 0x74, 0x06, 0x0f, 0xb8, 0x1b, 0x7d,
    0xaf, 0xbe, 0x02, 0x2d, 0x87, 0xe0, 0xfc, 0x3b, 0xb3, 0x0a, 0x50, 0x62, 0x65,
];
/// # Safety
/// The source owns/pins its actual bytes, readable without device effects, and
/// no writable alias can change them for this owner's entire retained lifetime.
/// Actual kernel construction additionally requires READ/noWRITE authority,
/// Memory::is_immutable() and !Memory::writable(). A timeout cannot unpin it.
pub unsafe trait ImmutableSource {
    fn len(&self) -> u64;
    fn read(&self, offset: u64, bytes: &mut [u8]) -> Result<()>;
}
/// Unforgeable through this safe API; retains the exact source it hashed.
/// The remote's signed user-PD loader remains responsible for authentication.
pub struct Verified<S: ImmutableSource> {
    source: S,
}
/// # Safety
/// Cloning must retain the identical already-verified byte owner and immutable
/// contents, not merely produce some other immutable source of the same type.
pub unsafe trait ImmutableClone: ImmutableSource + Clone {}
impl<S: ImmutableClone> Clone for Verified<S> {
    fn clone(&self)->Self{Self{source:self.source.clone()}}
}

impl<S: ImmutableSource> Verified<S> {
    /// CPU-only, bounded hashing before the actual finite service window is
    /// borrowed. No remote registration/publication is performed here.
    pub fn verify(source: S) -> Result<Self> {
        let len = source.len();
        if len != LOGICAL_BYTES && len != MODULE_BYTES {
            return Err(Error::Length);
        }
        let mut hash = Sha256::new();
        let mut block = [0u8; 1024];
        let mut offset = 0;
        while offset < len {
            let n = (len - offset).min(block.len() as u64) as usize;
            source.read(offset, &mut block[..n])?;
            let payload = LOGICAL_BYTES.saturating_sub(offset).min(n as u64) as usize;
            hash.update(&block[..payload]);
            if block[payload..n].iter().any(|b| *b != 0) {
                return Err(Error::Malformed);
            }
            offset += n as u64;
        }
        let digest: [u8; 32] = hash.finalize().into();
        if digest != SHA256 {
            return Err(Error::Correlation);
        }
        Ok(Self { source })
    }
    /// A verified asset whose bytes were checked by someone other than this
    /// function.
    ///
    /// `verify` is a statement about one real firmware image: its length and
    /// SHA-256 are the ones the modem will accept. That is the right thing to
    /// insist on before bytes are handed to a modem, and the wrong thing to
    /// require of a test of the protocol above it - which is why, as long as
    /// this was the only way to build one, nothing on a host had ever run the
    /// file service, a TFTP transfer or the publish condition, and six faults in
    /// that path had only ever appeared on a phone.
    ///
    /// Test builds only, and only reachable through the `#[path]` module
    /// inclusion the existing suites use. A production caller that wants a
    /// `Verified` has to produce the digest, which is the whole point of the
    /// type.
    #[cfg(test)]
    pub(crate) fn assume_verified(source: S) -> Self {
        Self { source }
    }

    pub fn len(&self) -> u64 {
        LOGICAL_BYTES
    }
    /// Logical file bytes only. Page padding and any other module remain private.
    pub fn read(&self, offset: u64, bytes: &mut [u8]) -> Result<()> {
        if offset.checked_add(bytes.len() as u64).is_none_or(|n| n > LOGICAL_BYTES) {
            return Err(Error::Range);
        }
        self.source.read(offset, bytes)
    }
}
