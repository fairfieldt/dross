//! The rule for turning firmware a process read from storage into memory the
//! modem start-up may trust as it trusts a boot module (MEM_SEAL_FIRMWARE).
//!
//! The bytes are read from the caller's memory once, into fresh memory nobody
//! else holds, and it is that copy which is hashed and kept. The caller may
//! still hold its own memory writable and change it during or after the call;
//! nothing it does reaches the copy, and what is accepted is what was hashed.
//! A copy is accepted only if its length and SHA-256 are one of the six files
//! the two phones' modem partitions hold (OxygenOS 11.1.2.2), and each of them
//! at most once per boot: the modem starts once, and a 60 MB copy is not
//! something to let a caller repeat.
use crate::{Error, Result};
use sha2::{Digest, Sha256};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Pin {
    EnchiladaMba,
    EnchiladaBundle,
    EnchiladaWlan,
    FajitaMba,
    FajitaBundle,
    FajitaWlan,
}

const fn nibble(c: u8) -> u8 {
    match c {
        b'0'..=b'9' => c - b'0',
        b'a'..=b'f' => c - b'a' + 10,
        _ => panic!("pin digest"),
    }
}
const fn hex(s: &str) -> [u8; 32] {
    let b = s.as_bytes();
    assert!(b.len() == 64);
    let mut out = [0u8; 32];
    let mut i = 0;
    while i < 32 {
        out[i] = nibble(b[2 * i]) << 4 | nibble(b[2 * i + 1]);
        i += 1;
    }
    out
}

/// Length and SHA-256 of each file, as the Wi-Fi gate images were built from:
/// results/oneplus-6/port-20261111/wifi/rfsa-inputs and
/// results/oneplus-6t/port-20261112/wifi-inputs. The bundles are
/// driver/qcom-mss/tools/pack-modem.py's packing of modem.mdt and its splits.
pub const PINS: [(Pin, u64, [u8; 32]); 6] = [
    (Pin::EnchiladaMba, 242_400, hex("539936eb1ab8d47249d84b5faf12c091b0c2ee493602d78e8b1570b1f5ffab13")),
    (Pin::EnchiladaBundle, 60_311_596, hex("e96f3260ec28ded485b806bc6cfd4f55427c54b6c4acdbc98819c7d62d73a98c")),
    (Pin::EnchiladaWlan, 3_035_876, hex("6c1490cd0af190f61622ffba6a74060fb81b7dafbe022d87e0fc3bb30a506265")),
    (Pin::FajitaMba, 242_400, hex("ba3cecbd9c41857f9e9685e4aa20a251eba9f789fc8103994da8c5284029914c")),
    (Pin::FajitaBundle, 60_311_576, hex("8153ea29e444257a558ae7788e232a51c6575fb7e09c5f731dae1f6cbeadd40a")),
    (Pin::FajitaWlan, 3_035_876, hex("0f81800262f534dc9ef7e9d28232ce3e9619d8424f8e4747d818cabbe03dc63a")),
];

/// Bytes moved per step, so neither side needs a buffer the size of a file.
pub const CHUNK: usize = 64 * 1024;

/// The caller's memory, read once.
pub trait Source {
    fn read(&mut self, offset: u64, out: &mut [u8]) -> Result<()>;
}
/// The fresh memory being sealed. Only the kernel holds it during the call.
pub trait Copy {
    fn write(&mut self, offset: u64, bytes: &[u8]) -> Result<()>;
    fn read(&self, offset: u64, out: &mut [u8]) -> Result<()>;
}

/// Which pins this boot has sealed.
#[derive(Debug, Default)]
pub struct Ledger {
    sealed: u8,
}

fn bit(pin: Pin) -> u8 {
    1 << pin as u8
}

impl Ledger {
    pub const fn new() -> Self {
        Self { sealed: 0 }
    }
    pub fn sealed(&self, pin: Pin) -> bool {
        self.sealed & bit(pin) != 0
    }

    /// Copy `length` bytes from `source` into `copy`, hash the copy, and accept
    /// it if it is a pin not sealed before this boot. `Range`: no pin has this
    /// length. `Format`: the copy is not a pinned file. `State`: that file was
    /// already sealed. On any error the copy must be discarded.
    pub fn seal(&mut self, length: u64, source: &mut impl Source, copy: &mut impl Copy) -> Result<Pin> {
        self.seal_in(&PINS, length, source, copy)
    }
    fn seal_in(
        &mut self,
        pins: &[(Pin, u64, [u8; 32])],
        length: u64,
        source: &mut impl Source,
        copy: &mut impl Copy,
    ) -> Result<Pin> {
        let candidates = pins.iter().filter(|(_, n, _)| *n == length);
        if candidates.clone().next().is_none() {
            return Err(Error::Range);
        }
        if candidates.clone().all(|(pin, _, _)| self.sealed(*pin)) {
            return Err(Error::State);
        }
        let mut buffer = alloc::vec![0u8; CHUNK];
        let mut at = 0u64;
        while at < length {
            let n = (length - at).min(CHUNK as u64) as usize;
            source.read(at, &mut buffer[..n])?;
            copy.write(at, &buffer[..n])?;
            at += n as u64;
        }
        // Hash what is kept, read back from the copy: never the caller's memory.
        let mut hash = Sha256::new();
        let mut at = 0u64;
        while at < length {
            let n = (length - at).min(CHUNK as u64) as usize;
            copy.read(at, &mut buffer[..n])?;
            hash.update(&buffer[..n]);
            at += n as u64;
        }
        let digest: [u8; 32] = hash.finalize().into();
        let (pin, _, _) = *candidates.clone().find(|(_, _, d)| *d == digest).ok_or(Error::Format)?;
        if self.sealed(pin) {
            return Err(Error::State);
        }
        self.sealed |= bit(pin);
        Ok(pin)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;

    /// A pin made for the tests: the real files are not in the tree.
    fn test_pins() -> Vec<u8> {
        Vec::from(&b"not a firmware file"[..])
    }

    struct Bytes(Vec<u8>);
    impl Source for Bytes {
        fn read(&mut self, offset: u64, out: &mut [u8]) -> Result<()> {
            let o = offset as usize;
            out.copy_from_slice(self.0.get(o..o + out.len()).ok_or(Error::Range)?);
            Ok(())
        }
    }
    impl Copy for Bytes {
        fn write(&mut self, offset: u64, bytes: &[u8]) -> Result<()> {
            let o = offset as usize;
            if self.0.len() < o + bytes.len() {
                self.0.resize(o + bytes.len(), 0);
            }
            self.0[o..o + bytes.len()].copy_from_slice(bytes);
            Ok(())
        }
        fn read(&self, offset: u64, out: &mut [u8]) -> Result<()> {
            let o = offset as usize;
            out.copy_from_slice(self.0.get(o..o + out.len()).ok_or(Error::Range)?);
            Ok(())
        }
    }

    /// A caller holding its memory writable elsewhere, changing it as soon as
    /// each piece has been read.
    struct Changing(Vec<u8>);
    impl Source for Changing {
        fn read(&mut self, offset: u64, out: &mut [u8]) -> Result<()> {
            let o = offset as usize;
            out.copy_from_slice(&self.0[o..o + out.len()]);
            self.0[o..o + out.len()].iter_mut().for_each(|b| *b ^= 0xff);
            Ok(())
        }
    }

    /// The real files are not in the tree, so the rule runs over a table that
    /// pins one made-up file; `PINS` itself is checked separately.
    fn seal_with(
        pins: &[(Pin, u64, [u8; 32])],
        ledger: &mut Ledger,
        length: u64,
        source: &mut impl Source,
        copy: &mut impl Copy,
    ) -> Result<Pin> {
        ledger.seal_in(pins, length, source, copy)
    }

    fn table() -> [(Pin, u64, [u8; 32]); 1] {
        let file = test_pins();
        [(Pin::EnchiladaMba, file.len() as u64, Sha256::digest(&file).into())]
    }

    #[test]
    fn a_pinned_file_is_sealed_once() {
        let file = test_pins();
        let mut ledger = Ledger::new();
        let mut copy = Bytes(Vec::new());
        let pin = seal_with(&table(), &mut ledger, file.len() as u64, &mut Bytes(file.clone()), &mut copy);
        assert_eq!(pin, Ok(Pin::EnchiladaMba));
        assert_eq!(copy.0, file);
        let again = seal_with(&table(), &mut ledger, file.len() as u64, &mut Bytes(file.clone()), &mut Bytes(Vec::new()));
        assert_eq!(again, Err(Error::State), "a double seal is refused");
    }

    #[test]
    fn a_changed_byte_or_a_wrong_length_is_refused() {
        let mut file = test_pins();
        file[3] ^= 1;
        let mut ledger = Ledger::new();
        let n = file.len() as u64;
        assert_eq!(seal_with(&table(), &mut ledger, n, &mut Bytes(file.clone()), &mut Bytes(Vec::new())), Err(Error::Format));
        assert_eq!(seal_with(&table(), &mut ledger, n + 1, &mut Bytes(file), &mut Bytes(Vec::new())), Err(Error::Range));
        assert!(!ledger.sealed(Pin::EnchiladaMba), "a refusal seals nothing");
    }

    #[test]
    fn a_writable_alias_changing_the_source_cannot_change_what_is_kept() {
        let file = test_pins();
        let mut source = Changing(file.clone());
        let mut copy = Bytes(Vec::new());
        let mut ledger = Ledger::new();
        assert_eq!(seal_with(&table(), &mut ledger, file.len() as u64, &mut source, &mut copy), Ok(Pin::EnchiladaMba));
        assert_ne!(source.0, file, "the caller changed its own memory");
        assert_eq!(copy.0, file, "the kept copy is what was hashed");
    }

    #[test]
    fn the_real_ledger_refuses_lengths_no_pin_has_and_unpinned_contents() {
        let mut ledger = Ledger::new();
        let file = test_pins();
        assert_eq!(ledger.seal(file.len() as u64, &mut Bytes(file), &mut Bytes(Vec::new())), Err(Error::Range));
        // The MBA's length with other contents: copied, hashed, refused.
        let other = alloc::vec![0x5au8; 242_400];
        let mut copy = Bytes(Vec::new());
        assert_eq!(ledger.seal(242_400, &mut Bytes(other.clone()), &mut copy), Err(Error::Format));
        assert_eq!(copy.0, other);
        assert!(PINS.iter().all(|(p, _, _)| !ledger.sealed(*p)));
    }

    #[test]
    fn the_real_ledger_refuses_a_second_seal_of_both_files_of_one_length() {
        let mut ledger = Ledger::new();
        ledger.sealed = bit(Pin::EnchiladaMba) | bit(Pin::FajitaMba);
        let other = alloc::vec![0u8; 242_400];
        assert_eq!(ledger.seal(242_400, &mut Bytes(other), &mut Bytes(Vec::new())), Err(Error::State));
    }

    #[test]
    fn the_table_has_six_distinct_files_in_two_sets() {
        for (i, a) in PINS.iter().enumerate() {
            for b in &PINS[i + 1..] {
                assert_ne!(a.0, b.0);
                assert_ne!(a.2, b.2);
            }
        }
        assert_eq!(PINS[0].2[..4], [0x53, 0x99, 0x36, 0xeb]);
        assert_eq!(PINS[5].2[31], 0x3a);
    }
}
