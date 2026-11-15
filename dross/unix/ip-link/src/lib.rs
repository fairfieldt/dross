//! OIPL v1 bounded datagram codec. No allocation or attachments.
#![no_std]
pub const MAX_PACKET: usize = 2024;
/// The longest message, a Coalesced one: what a kernel channel message holds.
pub const MAX_COALESCED: usize = 65536;
pub const HEADER: usize = 24;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Info {
    pub mtu: u32,
    pub families: u8,
    pub up: bool,
    pub generation: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Message<'a> {
    Info(Info),
    Packet {
        generation: u64,
        family: u8,
        bytes: &'a [u8],
    },
    /// One TCP packet joined from consecutive segments of `segment` payload bytes each (the last maybe fewer).
    Coalesced {
        generation: u64,
        family: u8,
        segment: u16,
        bytes: &'a [u8],
    },
    Link {
        generation: u64,
        up: bool,
    },
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Invalid;
fn boolean(b: u8) -> Result<bool, Invalid> {
    match b {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(Invalid),
    }
}
impl Info {
    pub fn validate(self) -> Result<Self, Invalid> {
        if self.generation == 0
            || self.families == 0
            || self.families & !3 != 0
            || !(576..=2000).contains(&self.mtu)
            || (self.families & 2 != 0 && self.mtu < 1280)
        {
            Err(Invalid)
        } else {
            Ok(self)
        }
    }
    pub fn supports(self, family: u8) -> bool {
        match family {
            4 => self.families & 1 != 0,
            6 => self.families & 2 != 0,
            _ => false,
        }
    }
}
pub fn decode(b: &[u8]) -> Result<Message<'_>, Invalid> {
    if b.len() < HEADER || b.len() > MAX_COALESCED || b[..6] != *b"OIPL\x01\0" {
        return Err(Invalid);
    }
    let opcode = u16::from_le_bytes([b[6], b[7]]);
    if opcode != 4 && b.len() > MAX_PACKET {
        return Err(Invalid);
    }
    let gen_at = if opcode == 1 { 16 } else { 8 };
    let generation = u64::from_le_bytes(b[gen_at..gen_at + 8].try_into().unwrap());
    if generation == 0 {
        return Err(Invalid);
    }
    match opcode {
        1 if b.len() == HEADER && b[14..16] == [0; 2] => Ok(Message::Info(
            Info {
                mtu: u32::from_le_bytes(b[8..12].try_into().unwrap()),
                families: b[12],
                up: boolean(b[13])?,
                generation,
            }
            .validate()?,
        )),
        2 if b[17..24] == [0; 7] && matches!(b[16], 4 | 6) => Ok(Message::Packet {
            generation,
            family: b[16],
            bytes: &b[24..],
        }),
        4 if b[17] == 0 && b[20..24] == [0; 4] && b[18..20] != [0; 2] && matches!(b[16], 4 | 6) => {
            Ok(Message::Coalesced {
                generation,
                family: b[16],
                segment: u16::from_le_bytes([b[18], b[19]]),
                bytes: &b[24..],
            })
        }
        3 if b.len() == HEADER && b[17..24] == [0; 7] => Ok(Message::Link {
            generation,
            up: boolean(b[16])?,
        }),
        _ => Err(Invalid),
    }
}
pub fn encode<'a>(m: Message<'_>, out: &'a mut [u8]) -> Result<&'a [u8], Invalid> {
    let len = HEADER
        + match m {
            Message::Packet { bytes, .. } | Message::Coalesced { bytes, .. } => bytes.len(),
            _ => 0,
        };
    let most = if matches!(m, Message::Coalesced { .. }) { MAX_COALESCED } else { MAX_PACKET };
    if len > most || len > out.len() {
        return Err(Invalid);
    }
    let b = &mut out[..len];
    b.fill(0);
    b[..6].copy_from_slice(b"OIPL\x01\0");
    match m {
        Message::Info(i) => {
            i.validate()?;
            b[6] = 1;
            b[8..12].copy_from_slice(&i.mtu.to_le_bytes());
            b[12] = i.families;
            b[13] = i.up as u8;
            b[16..24].copy_from_slice(&i.generation.to_le_bytes());
        }
        Message::Packet {
            generation,
            family,
            bytes,
        } => {
            b[6] = 2;
            b[8..16].copy_from_slice(&generation.to_le_bytes());
            b[16] = family;
            b[24..].copy_from_slice(bytes);
        }
        Message::Coalesced {
            generation,
            family,
            segment,
            bytes,
        } => {
            b[6] = 4;
            b[8..16].copy_from_slice(&generation.to_le_bytes());
            b[16] = family;
            b[18..20].copy_from_slice(&segment.to_le_bytes());
            b[24..].copy_from_slice(bytes);
        }
        Message::Link { generation, up } => {
            b[6] = 3;
            b[8..16].copy_from_slice(&generation.to_le_bytes());
            b[16] = up as u8;
        }
    }
    decode(b)?;
    Ok(b)
}
/// Endpoint sequencing. IP structure is checked separately by the engine.
#[derive(Default)]
pub struct State {
    pub info: Option<Info>,
    pub dropped: u64,
}
impl State {
    /// True means deliver a packet or apply a Link; false means a counted drop.
    pub fn accept(&mut self, m: Message<'_>) -> Result<bool, Invalid> {
        match (self.info, m) {
            (None, Message::Info(i)) => {
                self.info = Some(i.validate()?);
                Ok(true)
            }
            (Some(mut i), Message::Link { generation, up }) if generation > i.generation => {
                i.generation = generation;
                i.up = up;
                self.info = Some(i);
                Ok(true)
            }
            (
                Some(i),
                Message::Packet {
                    generation, family, ..
                }
                | Message::Coalesced {
                    generation, family, ..
                },
            ) if generation <= i.generation && i.supports(family) => {
                if generation < i.generation || !i.up {
                    self.dropped = self.dropped.saturating_add(1);
                    Ok(false)
                } else {
                    Ok(true)
                }
            }
            _ => Err(Invalid),
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_and_invalid() {
        let golden = *b"OIPL\x01\0\x01\0\xdc\x05\0\0\x03\x01\0\0\x01\0\0\0\0\0\0\0";
        let i = Info {
            mtu: 1500,
            families: 3,
            up: true,
            generation: 1,
        };
        assert_eq!(decode(&golden), Ok(Message::Info(i)));
        let mut out = [0; MAX_PACKET];
        assert_eq!(encode(Message::Info(i), &mut out).unwrap(), golden);
        for end in 0..24 {
            assert!(decode(&golden[..end]).is_err());
        }
        for offset in [4, 5, 6, 7, 12, 13, 14, 15] {
            let mut b = golden;
            b[offset] = 255;
            assert!(decode(&b).is_err());
        }
        assert!(decode(&[0; MAX_PACKET + 1]).is_err());
    }
    #[test]
    fn coalesced() {
        let bytes = [0x45u8; 3000];
        let m = Message::Coalesced { generation: 1, family: 4, segment: 1240, bytes: &bytes };
        let mut out = [0; MAX_COALESCED];
        let encoded = encode(m, &mut out).unwrap();
        assert_eq!(encoded.len(), HEADER + 3000);
        assert_eq!(decode(encoded), Ok(m));
        // A plain packet still can't be that long, nor a coalesced one have no segment size.
        assert!(encode(Message::Packet { generation: 1, family: 4, bytes: &bytes }, &mut out).is_err());
        assert!(encode(Message::Coalesced { generation: 1, family: 4, segment: 0, bytes: &bytes }, &mut out).is_err());
        assert!(decode(&[0; MAX_COALESCED + 1]).is_err());
    }
    #[test]
    fn sequencing() {
        let mut s = State::default();
        let p = Message::Packet {
            generation: 1,
            family: 4,
            bytes: &[],
        };
        assert!(s.accept(p).is_err());
        s.accept(Message::Info(Info {
            mtu: 1500,
            families: 1,
            up: true,
            generation: 1,
        }))
        .unwrap();
        assert_eq!(s.accept(p), Ok(true));
        s.accept(Message::Link {
            generation: 2,
            up: false,
        })
        .unwrap();
        assert_eq!(s.accept(p), Ok(false));
        assert!(
            s.accept(Message::Link {
                generation: 2,
                up: true
            })
            .is_err()
        );
        assert!(
            s.accept(Message::Packet {
                generation: 3,
                family: 4,
                bytes: &[]
            })
            .is_err()
        );
    }
}
