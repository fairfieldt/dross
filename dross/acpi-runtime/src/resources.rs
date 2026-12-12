//! The few ISA resource descriptors a legacy device's _CRS/_SRS carry (ACPI
//! 6.5 section 6.4): IO ranges and IRQ masks. Everything else is kept by tag
//! so a caller can tell it was there.
use alloc::vec::Vec;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resource {
    /// IO (Decode16/10): the range is fixed when minimum equals maximum.
    Io { minimum: u16, maximum: u16, alignment: u8, length: u8 },
    FixedIo { base: u16, length: u8 },
    /// IRQ / IRQNoFlags: a mask of lines and, when present, the flags byte.
    Irq { mask: u16, flags: Option<u8> },
    /// Small descriptors by tag (bits 6:3), large ones by 0x80 | tag.
    Other(u8),
}

/// Parse a resource template up to its end tag. None when it is malformed or
/// has no end tag.
pub fn parse(buffer: &[u8]) -> Option<Vec<Resource>> {
    let mut out = Vec::new();
    let mut at = 0;
    while at < buffer.len() {
        let head = buffer[at];
        if head & 0x80 == 0 {
            let tag = (head >> 3) & 0x0f;
            let len = (head & 7) as usize;
            let body = buffer.get(at + 1..at + 1 + len)?;
            match (tag, len) {
                (0x0f, 1) => return Some(out),
                (0x04, 2 | 3) => out.push(Resource::Irq {
                    mask: u16::from_le_bytes([body[0], body[1]]),
                    flags: body.get(2).copied(),
                }),
                (0x08, 7) => out.push(Resource::Io {
                    minimum: u16::from_le_bytes([body[1], body[2]]),
                    maximum: u16::from_le_bytes([body[3], body[4]]),
                    alignment: body[5],
                    length: body[6],
                }),
                (0x09, 3) => out.push(Resource::FixedIo {
                    base: u16::from_le_bytes([body[0], body[1]]) & 0x3ff,
                    length: body[2],
                }),
                (0x04 | 0x08 | 0x09 | 0x0f, _) => return None,
                _ => out.push(Resource::Other(tag)),
            }
            at += 1 + len;
        } else {
            let len = u16::from_le_bytes([*buffer.get(at + 1)?, *buffer.get(at + 2)?]) as usize;
            buffer.get(at + 3..at + 3 + len)?;
            out.push(Resource::Other(head));
            at += 3 + len;
        }
    }
    None
}

/// The template a one-range, one-line device's _SRS takes: a fixed IO range
/// (Decode16) and an IRQNoFlags with one line, then the end tag.
pub fn io_and_irq(base: u16, length: u8, irq: u8) -> [u8; 13] {
    let [lo, hi] = base.to_le_bytes();
    let [mlo, mhi] = (1u16 << (irq & 15)).to_le_bytes();
    [0x47, 0x01, lo, hi, lo, hi, 0x01, length, 0x22, mlo, mhi, 0x79, 0x00]
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn an_io_range_and_an_irq_mask_come_back_with_their_fields() {
        let template = io_and_irq(0x1080, 0x20, 11);
        assert_eq!(
            parse(&template),
            Some(alloc::vec![
                Resource::Io { minimum: 0x1080, maximum: 0x1080, alignment: 1, length: 0x20 },
                Resource::Irq { mask: 1 << 11, flags: None },
            ])
        );
        // The SPIC's _SRS reads the base's bytes at 2 and 3 and the mask's word at 9.
        assert_eq!((template[2], template[3]), (0x80, 0x10));
        assert_eq!(u16::from_le_bytes([template[9], template[10]]), 0x800);
    }
    #[test]
    fn large_descriptors_are_kept_by_tag_and_skipped_by_length() {
        // Memory32Fixed (0x86, 9 bytes), then IRQ with flags, then the end tag.
        let mut b = alloc::vec![0x86, 9, 0, 1, 0, 0, 0xf8, 0xff, 0, 0, 8, 0];
        b.extend_from_slice(&[0x23, 0x00, 0x02, 0x18, 0x79, 0x00]);
        assert_eq!(
            parse(&b),
            Some(alloc::vec![Resource::Other(0x86), Resource::Irq { mask: 0x200, flags: Some(0x18) }])
        );
    }
    #[test]
    fn a_template_without_its_end_tag_or_with_a_short_descriptor_is_refused() {
        assert_eq!(parse(&[0x47, 1, 0x80, 0x10, 0x80, 0x10, 1, 0x20]), None);
        assert_eq!(parse(&[0x47, 1, 0x80]), None);
        assert_eq!(parse(&[0x86, 9, 0]), None);
        assert_eq!(parse(&[0x79, 0]), Some(Vec::new()));
    }
}
