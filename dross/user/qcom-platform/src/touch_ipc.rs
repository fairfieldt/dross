//! Private finite touch-worker records. Only the supervisor owns the OSCR seat.
use dross_abi::{
    Error,
    touch::{Contact, Contacts, PANELS, Report},
};
/// The largest sensor maxima of the panels touch reports for (the 6T's). The
/// kernel has already bounded each contact by its own controller's.
const MAX: (u16, u16) = {
    let (mut x, mut y, mut i) = (0, 0, 0);
    while i < PANELS.len() {
        if PANELS[i].0 > x {
            x = PANELS[i].0;
        }
        if PANELS[i].1 > y {
            y = PANELS[i].1;
        }
        i += 1;
    }
    (x, y)
};

pub const BYTES: usize = 128;
const MAGIC: &[u8; 4] = b"TCW1";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Record {
    pub sequence: u64,
    pub epoch: u64,
    pub time_ns: u64,
    pub seed: bool,
    /// None terminates this worker; it is a cancellation, never a lift.
    pub frame: Option<Contacts>,
}
impl Record {
    pub fn from_report(r: Report, sequence: u64) -> Result<Option<Self>, Error> {
        if r.status & 0xc0 != 0 || r.status & 15 > 1 {
            return Err(Error::InvalidArgs);
        }
        let Some(frame) = r.frame else {
            return Ok(None);
        };
        let record = Self {
            sequence,
            epoch: r.epoch,
            time_ns: r.time_ns,
            seed: r.seed,
            frame: Some(frame),
        };
        record.validate()?;
        Ok(Some(record))
    }
    fn validate(&self) -> Result<(), Error> {
        if self.sequence == 0
            || self.epoch == 0
            || self.time_ns == 0
            || self.seed && (self.sequence != 1 || self.frame.is_none())
        {
            return Err(Error::InvalidArgs);
        }
        if let Some(frame) = self.frame {
            if frame.count > 10 {
                return Err(Error::InvalidArgs);
            }
            let mut ids = 0u16;
            for (i, p) in frame.slots.iter().enumerate() {
                if i >= usize::from(frame.count) {
                    if *p != Contact::default() {
                        return Err(Error::InvalidArgs);
                    }
                } else {
                    if p.id >= 10 || ids & (1 << p.id) != 0 || p.x > MAX.0 || p.y > MAX.1 {
                        return Err(Error::InvalidArgs);
                    }
                    ids |= 1 << p.id;
                }
            }
        }
        Ok(())
    }
    pub fn encode(self) -> Result<[u8; BYTES], Error> {
        self.validate()?;
        let mut b = [0; BYTES];
        b[..4].copy_from_slice(MAGIC);
        b[4..8].copy_from_slice(&1u32.to_le_bytes());
        for (at, value) in [(8, self.sequence), (16, self.epoch), (24, self.time_ns)] {
            b[at..at + 8].copy_from_slice(&value.to_le_bytes());
        }
        b[33] = u8::from(self.seed);
        b[34] = u8::from(self.frame.is_none());
        if let Some(f) = self.frame {
            b[32] = f.count;
            for (i, p) in f.slots.iter().enumerate().take(usize::from(f.count)) {
                let at = 48 + i * 8;
                b[at] = p.id;
                b[at + 1] = p.pressure;
                b[at + 2..at + 4].copy_from_slice(&p.x.to_le_bytes());
                b[at + 4..at + 6].copy_from_slice(&p.y.to_le_bytes());
            }
        }
        Ok(b)
    }
    pub fn decode(b: &[u8]) -> Result<Self, Error> {
        if b.len() != BYTES
            || &b[..4] != MAGIC
            || b[4..8] != 1u32.to_le_bytes()
            || b[32] > 10
            || b[33] > 1
            || b[34] > 1
            || b[35..48].iter().any(|v| *v != 0)
            || b[34] == 1 && b[32] != 0
        {
            return Err(Error::InvalidArgs);
        }
        let mut slots = [Contact::default(); 10];
        for (i, p) in slots.iter_mut().enumerate() {
            let at = 48 + i * 8;
            if i >= usize::from(b[32]) {
                if b[at..at + 8].iter().any(|v| *v != 0) {
                    return Err(Error::InvalidArgs);
                }
            } else {
                if b[at + 6..at + 8] != [0, 0] {
                    return Err(Error::InvalidArgs);
                }
                *p = Contact {
                    id: b[at],
                    pressure: b[at + 1],
                    x: u16::from_le_bytes(b[at + 2..at + 4].try_into().unwrap()),
                    y: u16::from_le_bytes(b[at + 4..at + 6].try_into().unwrap()),
                };
            }
        }
        let r = Self {
            sequence: u64::from_le_bytes(b[8..16].try_into().unwrap()),
            epoch: u64::from_le_bytes(b[16..24].try_into().unwrap()),
            time_ns: u64::from_le_bytes(b[24..32].try_into().unwrap()),
            seed: b[33] == 1,
            frame: if b[34] == 0 {
                Some(Contacts {
                    count: b[32],
                    slots,
                })
            } else {
                None
            },
        };
        r.validate()?;
        Ok(r)
    }
}

/// A channel is bound to one spawned worker; any malformed/replayed epoch is terminal.
#[derive(Default)]
pub struct Receiver {
    last: Option<Record>,
    terminal: bool,
}
impl Receiver {
    pub fn accept(&mut self, bytes: &[u8], handles: usize) -> Result<Record, Error> {
        if self.terminal {
            return Err(Error::AccessDenied);
        }
        let result = (|| {
            if handles != 0 {
                return Err(Error::InvalidArgs);
            }
            let r = Record::decode(bytes)?;
            if let Some(old) = self.last {
                if r.epoch != old.epoch
                    || old.sequence.checked_add(1) != Some(r.sequence)
                    || r.time_ns < old.time_ns
                    || r.seed
                {
                    return Err(Error::InvalidArgs);
                }
            } else if !r.seed || r.sequence != 1 {
                return Err(Error::InvalidArgs);
            }
            Ok(r)
        })();
        match result {
            Ok(r) => {
                self.last = Some(r);
                self.terminal = r.frame.is_none();
                Ok(r)
            }
            Err(e) => {
                self.terminal = true;
                Err(e)
            }
        }
    }
}

/// Private compositor receipt, produced only in its completed-presentation callback. The size is one of the
/// panels touch reports for, in pixels.
pub fn ready_record(width: u32, height: u32, presents: u64) -> Result<[u8; 24], Error> {
    let panel = PANELS.iter().any(|&(x, y)| (width, height) == (u32::from(x) + 1, u32::from(y) + 1));
    if !panel || presents == 0 {
        return Err(Error::InvalidArgs);
    }
    let mut b = [0; 24];
    b[..4].copy_from_slice(b"CPRD");
    b[4..8].copy_from_slice(&1u32.to_le_bytes());
    b[8..12].copy_from_slice(&width.to_le_bytes());
    b[12..16].copy_from_slice(&height.to_le_bytes());
    b[16..24].copy_from_slice(&presents.to_le_bytes());
    Ok(b)
}
pub fn accept_ready(b: &[u8], handles: usize) -> Result<u64, Error> {
    if b.len() != 24 || handles != 0 || &b[..4] != b"CPRD" || b[4..8] != 1u32.to_le_bytes() {
        return Err(Error::InvalidArgs);
    }
    let width = u32::from_le_bytes(b[8..12].try_into().unwrap());
    let height = u32::from_le_bytes(b[12..16].try_into().unwrap());
    let presents = u64::from_le_bytes(b[16..24].try_into().unwrap());
    ready_record(width, height, presents)?;
    Ok(presents)
}
