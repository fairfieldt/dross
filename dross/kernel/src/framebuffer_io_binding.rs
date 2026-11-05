//! Read-only boot binding of the GOP span to a unique PCI BAR0 and bridge path.
//! No BAR sizing, caller-selected BDF or GPU-aperture access is performed.
extern crate alloc;
use alloc::vec::Vec;
use dross_abi::Error;

type R<T> = Result<T, Error>;
type Reader<'a> = dyn Fn(u16, u16, u8) -> R<u32> + 'a;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Function {
    pub bdf: u16,
    pub id: u32,
    pub class: u32,
    pub header: u8,
}
#[derive(Clone, Debug, PartialEq, Eq)]
struct Caps {
    head: u8,
    chain: [(u8, u16); 48],
    lengths: [u8; 48],
    layouts: [u16; 48],
    count: usize,
    pm: u16,
    pmc: u16,
}
// Minimum implemented ranges from Linux pci_regs.h / PCI PM/MSI/PCIe
// layouts. Unknown capabilities are not assumed to be two-byte headers.
fn capability_layout(bdf: u16, at: u16, id: u8, read: &Reader<'_>) -> R<(u8, u16)> {
    let word = || read(bdf, at + 2, 2).map(|v| v as u16);
    Ok(match id {
        1 => (8, 0),
        3 => (8, 0), // VPD; never access its address/data payload.
        5 => {
            let control = word()?;
            let capable = (control >> 1) & 7;
            if control & 0xfe00 != 0 || capable > 5 || (control >> 4) & 7 > capable {
                return Err(Error::InvalidArgs);
            }
            let length = if control & 0x80 != 0 { 16 } else { 12 }
                + if control & 0x100 != 0 { 8 } else { 0 };
            (length, control & 0x018e) // Layout/capacity only, not enable/MME.
        }
        9 => {
            let length = read(bdf, at + 2, 1)? as u8;
            if length < 3 {
                return Err(Error::InvalidArgs);
            }
            (length, 0) // Vendor payload opaque and never replayed.
        }
        0x0d => (8, 0), // Bridge subsystem IDs.
        0x10 => {
            let flags = word()?;
            let version = flags & 15;
            let kind = (flags >> 4) & 15;
            let slot = flags & 0x100 != 0;
            let header = read(bdf, 14, 1)? & 0x7f;
            if !matches!(version, 1 | 2)
                || flags & 0xc000 != 0
                || !(if header == 0 {
                    matches!(kind, 0 | 1 | 9)
                } else if header == 1 {
                    matches!(kind, 4 | 5 | 6 | 7 | 8)
                } else {
                    false
                })
                || (slot && !matches!(kind, 4 | 6))
            {
                return Err(Error::InvalidArgs);
            }
            let length = if version == 2 {
                if slot {
                    0x3c
                } else if kind == 9 {
                    0x2c
                } else {
                    0x34
                }
            } else if kind == 4 {
                0x24
            } else if slot {
                0x1c
            } else if kind == 9 {
                0x0c
            } else {
                0x14
            };
            (length, flags)
        }
        0x11 => {
            let control = word()?;
            if control & 0x3800 != 0 {
                return Err(Error::InvalidArgs);
            }
            (12, control & 0x07ff) // Table size only, not enable/function mask.
        }
        _ => return Err(Error::NotFound),
    })
}
impl Caps {
    fn capture(bdf: u16, read: &Reader<'_>) -> R<Self> {
        if read(bdf, 6, 2)? & 0x10 == 0 {
            return Err(Error::NotFound);
        }
        let head = read(bdf, 0x34, 1)? as u8;
        let mut out = Self {
            head,
            chain: [(0, 0); 48],
            lengths: [0; 48],
            layouts: [0; 48],
            count: 0,
            pm: 0,
            pmc: 0,
        };
        let mut at = u16::from(head);
        let mut seen = 0u64;
        while at != 0 {
            if !(0x40..=0xfc).contains(&at) || at & 3 != 0 || seen & (1 << (at / 4)) != 0 {
                return Err(Error::InvalidArgs);
            }
            // A next pointer may alias an earlier payload without repeating its
            // header address. Refuse before interpreting that payload as a cap.
            if (0..out.count).any(|i| {
                at >= u16::from(out.chain[i].0)
                    && at < u16::from(out.chain[i].0) + u16::from(out.lengths[i])
            }) {
                return Err(Error::InvalidArgs);
            }
            seen |= 1 << (at / 4);
            let header = read(bdf, at, 2)? as u16;
            if header == 0xffff || header & 255 == 0 || header & 255 == 255 {
                return Err(Error::NotFound);
            }
            let (length, layout) = capability_layout(bdf, at, (header & 255) as u8, read)?;
            let end = at + u16::from(length);
            if end > 0x100
                || (0..out.count).any(|i| {
                    let start = u16::from(out.chain[i].0);
                    at < start + u16::from(out.lengths[i]) && start < end
                })
            {
                return Err(Error::InvalidArgs);
            }
            out.chain[out.count] = (at as u8, header);
            out.lengths[out.count] = length;
            out.layouts[out.count] = layout;
            out.count += 1;
            if header & 255 == 1 {
                if out.pm != 0 || at > 0xf8 {
                    return Err(Error::InvalidArgs);
                }
                out.pm = at;
                out.pmc = read(bdf, at + 2, 2)? as u16;
                if out.pmc == 0xffff || !(1..=3).contains(&(out.pmc & 7)) {
                    return Err(Error::InvalidArgs);
                }
            }
            at = header >> 8;
        }
        if out.pm == 0 {
            return Err(Error::NotFound);
        }
        Ok(out)
    }
    fn d0(&self, bdf: u16, read: &Reader<'_>) -> R<()> {
        if Self::capture(bdf, read)? != *self {
            return Err(Error::NotFound);
        }
        let pmcsr = read(bdf, self.pm + 4, 2)?;
        if pmcsr == 0xffff || pmcsr & 3 != 0 {
            return Err(Error::Busy);
        }
        Ok(())
    }
}
fn identity(function: Function, read: &Reader<'_>) -> R<()> {
    if read(function.bdf, 0, 4)? != function.id
        || function.id & 0xffff == 0xffff
        || read(function.bdf, 8, 4)? != function.class
        || read(function.bdf, 14, 1)? != u32::from(function.header)
    {
        return Err(Error::NotFound);
    }
    Ok(())
}
fn decode(bdf: u16, read: &Reader<'_>) -> R<()> {
    let command = read(bdf, 4, 2)?;
    if command == 0xffff || command & 2 == 0 {
        return Err(Error::Busy);
    }
    Ok(())
}
#[derive(Clone, Debug)]
struct Bridge {
    function: Function,
    caps: Caps,
    route: u32,
    window: [u32; 3],
}
impl Bridge {
    fn window(&self, base: u64, end: u64) -> R<()> {
        let [low, hi_base, hi_limit] = self.window;
        if low & 15 != 1 || (low >> 16) & 15 != 1 {
            return Err(Error::InvalidArgs);
        }
        let start = (u64::from(hi_base) << 32) | (u64::from(low & 0xfff0) << 16);
        let limit = (u64::from(hi_limit) << 32) | (u64::from((low >> 16) & 0xfff0) << 16) | 0xfffff;
        if start > base || limit < end - 1 {
            return Err(Error::OutOfRange);
        }
        Ok(())
    }
    fn verify(&self, base: u64, end: u64, read: &Reader<'_>) -> R<()> {
        identity(self.function, read)?;
        self.caps.d0(self.function.bdf, read)?;
        decode(self.function.bdf, read)?;
        if read(self.function.bdf, 0x18, 4)? & 0x00ffffff != self.route
            || [
                read(self.function.bdf, 0x24, 4)?,
                read(self.function.bdf, 0x28, 4)?,
                read(self.function.bdf, 0x2c, 4)?,
            ] != self.window
        {
            return Err(Error::NotFound);
        }
        self.window(base, end)
    }
}
#[derive(Clone, Debug)]
pub struct Binding {
    function: Function,
    caps: Caps,
    bar: [u32; 2],
    base: u64,
    end: u64,
    bridges: Vec<Bridge>,
}
impl Binding {
    /// The GOP size is its surface span, never an inferred BAR aperture size.
    pub fn capture(
        functions: &[Function],
        root_bus: u8,
        base: u64,
        size: u64,
        read: &Reader<'_>,
    ) -> R<Self> {
        let end = base.checked_add(size).ok_or(Error::OutOfRange)?;
        if base == 0 || base & 4095 != 0 || size == 0 {
            return Err(Error::InvalidArgs);
        }
        let mut candidate = None;
        for &function in functions {
            if function.class >> 24 != 3 || function.header & 0x7f != 0 {
                continue;
            }
            identity(function, read)?;
            let low = read(function.bdf, 0x10, 4)?;
            if low & 15 != 12 {
                continue;
            } //64-bit prefetchable memory BAR0.
            let high = read(function.bdf, 0x14, 4)?;
            if (u64::from(high) << 32 | u64::from(low & !15)) != base {
                continue;
            }
            if candidate.replace((function, [low, high])).is_some() {
                return Err(Error::InvalidArgs);
            }
        }
        let (function, bar) = candidate.ok_or(Error::NotFound)?;
        let caps = Caps::capture(function.bdf, read)?;
        caps.d0(function.bdf, read)?;
        decode(function.bdf, read)?;
        let mut bridges = Vec::new();
        let mut bus = (function.bdf >> 8) as u8;
        while bus != root_bus {
            let mut parent = None;
            for &f in functions {
                if f.header & 0x7f != 1 || f.class >> 16 != 0x0604 {
                    continue;
                }
                let route = read(f.bdf, 0x18, 4)? & 0x00ffffff;
                let primary = route as u8;
                let secondary = (route >> 8) as u8;
                let subordinate = (route >> 16) as u8;
                if secondary != 0 && secondary <= bus && bus <= subordinate {
                    if primary != (f.bdf >> 8) as u8 || primary >= secondary {
                        return Err(Error::InvalidArgs);
                    }
                    let span = subordinate - secondary;
                    match parent {
                        Some((_, _, previous)) if previous == span => {
                            return Err(Error::InvalidArgs);
                        }
                        Some((_, _, previous)) if previous < span => {}
                        _ => parent = Some((f, route, span)),
                    }
                }
            }
            let (f, route, _) = parent.ok_or(Error::NotFound)?;
            if (f.bdf >> 8) as u8 >= bus || bridges.iter().any(|p: &Bridge| p.function.bdf == f.bdf)
            {
                return Err(Error::InvalidArgs);
            }
            let bridge = Bridge {
                function: f,
                caps: Caps::capture(f.bdf, read)?,
                route,
                window: [
                    read(f.bdf, 0x24, 4)?,
                    read(f.bdf, 0x28, 4)?,
                    read(f.bdf, 0x2c, 4)?,
                ],
            };
            bridge.verify(base, end, read)?;
            bus = (f.bdf >> 8) as u8;
            bridges.push(bridge);
        }
        Ok(Self {
            function,
            caps,
            bar,
            base,
            end,
            bridges,
        })
    }
    pub fn verify(&self, read: &Reader<'_>) -> R<()> {
        // Verify ancestors before any downstream configuration access.
        for bridge in self.bridges.iter().rev() {
            bridge.verify(self.base, self.end, read)?;
        }
        identity(self.function, read)?;
        self.caps.d0(self.function.bdf, read)?;
        decode(self.function.bdf, read)?;
        if [
            read(self.function.bdf, 0x10, 4)?,
            read(self.function.bdf, 0x14, 4)?,
        ] != self.bar
        {
            return Err(Error::NotFound);
        }
        Ok(())
    }
    pub fn bdf(&self) -> u16 {
        self.function.bdf
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    struct Config(BTreeMap<u16, [u8; 4096]>);
    impl Config {
        fn set(&mut self, bdf: u16, at: u16, width: u8, value: u32) {
            self.0.entry(bdf).or_insert([0; 4096])[at as usize..at as usize + width as usize]
                .copy_from_slice(&value.to_le_bytes()[..width as usize]);
        }
        fn read(&self, bdf: u16, at: u16, width: u8) -> R<u32> {
            let raw = self.0.get(&bdf).ok_or(Error::NotFound)?;
            let mut value = [0; 4];
            value[..width as usize]
                .copy_from_slice(&raw[at as usize..at as usize + width as usize]);
            Ok(u32::from_le_bytes(value))
        }
    }
    fn fixture() -> (Config, Vec<Function>) {
        let mut c = Config(BTreeMap::new());
        let f = alloc::vec![
            Function {
                bdf: 0x41,
                id: 0x16481022,
                class: 0x06040000,
                header: 1
            },
            Function {
                bdf: 0x400,
                id: 0x163f1002,
                class: 0x030000ae,
                header: 0x80
            }
        ];
        for x in &f {
            for (at, w, v) in [
                (0, 4, x.id),
                (8, 4, x.class),
                (14, 1, u32::from(x.header)),
                (4, 2, 2),
                (6, 2, 0x10),
                (0x34, 1, 0x50),
                (0x50, 2, 1),
                (0x52, 2, 3),
            ] {
                c.set(x.bdf, at, w, v);
            }
        }
        for (b, at, v) in [
            (0x400, 0x10, 0xe000000c),
            (0x400, 0x14, 0xf8),
            (0x41, 0x18, 0x00040400),
            (0x41, 0x24, 0xf011e001),
            (0x41, 0x28, 0xf8),
            (0x41, 0x2c, 0xf8),
        ] {
            c.set(b, at, 4, v);
        }
        (c, f)
    }
    const BASE: u64 = 0xf8e0000000;
    const SIZE: u64 = 0x410000;
    #[test]
    fn exact_gop_span_and_64bit_bridge_window_bind_without_sizing() {
        let (c, f) = fixture();
        let b = Binding::capture(&f, 0, BASE, SIZE, &|b, a, w| c.read(b, a, w)).unwrap();
        assert_eq!(b.bdf(), 0x400);
        assert_eq!(b.verify(&|b, a, w| c.read(b, a, w)), Ok(()));
    }
    #[test]
    fn contained_offset_cannot_infer_a_bar_bound() {
        let (c, f) = fixture();
        assert!(matches!(
            Binding::capture(&f, 0, BASE + 4096, SIZE, &|b, a, w| c.read(b, a, w)),
            Err(Error::NotFound)
        ));
        assert!(Binding::capture(&f, 0, BASE, u64::MAX, &|b, a, w| c.read(b, a, w)).is_err());
    }
    #[test]
    fn ambiguous_alias_refuses() {
        let (mut c, mut f) = fixture();
        let mut other = f[1];
        other.bdf = 0x408;
        c.0.insert(other.bdf, c.0[&0x400]);
        f.push(other);
        assert!(matches!(
            Binding::capture(&f, 0, BASE, SIZE, &|b, a, w| c.read(b, a, w)),
            Err(Error::InvalidArgs)
        ));
    }
    #[test]
    fn inactive_parent_rejects_before_downstream_read() {
        let (mut c, f) = fixture();
        let b = Binding::capture(&f, 0, BASE, SIZE, &|b, a, w| c.read(b, a, w)).unwrap();
        c.set(0x41, 0x54, 2, 3);
        assert_eq!(
            b.verify(&|b, a, w| {
                assert_ne!(b, 0x400);
                c.read(b, a, w)
            }),
            Err(Error::Busy)
        );
    }
    #[test]
    fn state_decode_bar_layout_routing_and_window_changes_refuse_release() {
        for (bdf, at, w, value) in [
            (0x400, 0x54, 2, 3),
            (0x400, 4, 2, 0),
            (0x400, 0x10, 4, 0xf000000c),
            (0x400, 0x52, 2, 2),
            (0x400, 0x34, 1, 0x51),
            (0x400, 0, 4, u32::MAX),
            (0x400, 14, 1, 0),
            (0x41, 0x18, 4, 0x00050500),
            (0x41, 0x24, 4, 0xe001e001),
            (0x41, 4, 2, 0),
        ] {
            let (mut c, f) = fixture();
            let b = Binding::capture(&f, 0, BASE, SIZE, &|b, a, w| c.read(b, a, w)).unwrap();
            c.set(bdf, at, w, value);
            assert!(
                b.verify(&|b, a, w| c.read(b, a, w)).is_err(),
                "{bdf:x}/{at:x}"
            );
        }
    }
    #[test]
    fn malformed_or_missing_capability_and_window_gap_refuse_binding() {
        for (bdf, at, w, value) in [
            (0x400, 0x50, 2, 0x5001),
            (0x41, 0x24, 4, 0xe001e001),
            (0x400, 0x50, 2, 0xffff),
            (0x41, 0x24, 4, 0xf010e000),
        ] {
            let (mut c, f) = fixture();
            c.set(bdf, at, w, value);
            assert!(Binding::capture(&f, 0, BASE, SIZE, &|b, a, w| c.read(b, a, w)).is_err());
        }
    }
}

#[cfg(test)]
mod payload_tests {
    use super::*;
    use std::collections::BTreeMap;
    fn fixture() -> BTreeMap<u16, u32> {
        // A valid endpoint chain:PM50,MSI60(64bit+PVM),PCIe80(v2),
        // vendorC0(8bytes),MSI-XD0,SSVIDE0. No configuration writes occur.
        [
            (6, 0x10),
            (14, 0),
            (0x34, 0x50),
            (0x50, 0x6001),
            (0x52, 3),
            (0x54, 0),
            (0x60, 0x8005),
            (0x62, 0x180),
            (0x80, 0xc010),
            (0x82, 2),
            (0xc0, 0xd009),
            (0xc2, 8),
            (0xd0, 0xe011),
            (0xd2, 3),
            (0xe0, 0x0d),
        ]
        .into_iter()
        .collect()
    }
    fn get(c: &BTreeMap<u16, u32>, at: u16) -> R<u32> {
        Ok(c.get(&at).copied().unwrap_or(0))
    }
    #[test]
    fn known_payload_ranges_and_mutable_msi_flags_are_distinguished() {
        let mut c = fixture();
        let before = Caps::capture(0, &|_, a, _| get(&c, a)).unwrap();
        assert_eq!(before.lengths[1], 24);
        assert_eq!(before.lengths[2], 0x34);
        c.insert(0x62, 0x181); // MSI enable may change without a layout change.
        assert_eq!(Caps::capture(0, &|_, a, _| get(&c, a)).unwrap(), before);
        c.insert(0x62, 0x80); // PVM layout changed, not merely enable.
        assert_ne!(Caps::capture(0, &|_, a, _| get(&c, a)).unwrap(), before);
    }
    #[test]
    fn msi_variants_and_pcie_type_version_ranges_have_bounded_lengths() {
        for (control, length) in [(0, 12), (0x80, 16), (0x100, 20), (0x180, 24)] {
            let mut c = fixture();
            c.insert(0x62, control);
            assert_eq!(
                Caps::capture(0, &|_, a, _| get(&c, a)).unwrap().lengths[1],
                length
            );
        }
        for (flags, header, length) in [
            (1, 0, 0x14),
            (2, 0, 0x34),
            (0x91, 0, 0x0c),
            (0x92, 0, 0x2c),
            (0x41, 1, 0x24),
            (0x42, 1, 0x34),
            (0x142, 1, 0x3c),
        ] {
            assert_eq!(
                capability_layout(0, 0x40, 0x10, &|_, a, _| Ok(if a == 0x42 {
                    flags
                } else if a == 14 {
                    header
                } else {
                    0
                }))
                .unwrap()
                .0,
                length
            );
        }
    }
    #[test]
    fn msi_and_pcie_payload_cannot_alias_synthetic_pm_header() {
        for (id, control) in [(5, 0x180), (0x10, 2)] {
            let mut c = fixture();
            c.insert(0x34, 0x40);
            c.insert(0x40, 0x5000 | id);
            c.insert(0x42, control);
            assert_eq!(
                Caps::capture(0, &|_, a, _| {
                    assert_ne!(a, 0x50, "aliased payload interpreted as PM");
                    get(&c, a)
                }),
                Err(Error::InvalidArgs)
            );
        }
    }
    #[test]
    fn backtracking_payload_overlap_vendor_alias_and_unknown_caps_refuse() {
        let mut c = fixture();
        c.insert(0x34, 0xc0);
        c.insert(0xc0, 0xb809);
        c.insert(0xc2, 8);
        c.insert(0xb8, 0x5005);
        c.insert(0xba, 0x180); // MSI B8..D0 overlaps prior C0..C8.
        assert!(Caps::capture(0, &|_, a, _| get(&c, a)).is_err());
        let mut c = fixture();
        c.insert(0x34, 0x48);
        c.insert(0x48, 0x5009);
        c.insert(0x4a, 16);
        assert!(Caps::capture(0, &|_, a, _| get(&c, a)).is_err());
        let mut c = fixture();
        c.insert(0xe0, 0x7e);
        assert_eq!(
            Caps::capture(0, &|_, a, _| get(&c, a)),
            Err(Error::NotFound)
        );
    }
    #[test]
    fn malformed_versions_types_replacements_and_sizes_refuse() {
        for (at, value) in [
            (0x82, 0),
            (0x82, 3),
            (0x82, 0x42),
            (0x82, 0xf2),
            (0x82, 0x102),
            (0x62, 0x1c0),
            (0x62, 0xfe00),
            (0xc2, 2),
            (0xc2, 255),
            (0x50, 0x6011),
        ] {
            let mut c = fixture();
            c.insert(at, value);
            assert!(
                Caps::capture(0, &|_, a, _| get(&c, a)).is_err(),
                "{at:x}/{value:x}"
            );
        }
    }
}
