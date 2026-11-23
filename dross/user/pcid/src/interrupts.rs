//! PCI message interrupt lifecycle, with configuration readback before handle retirement.
use alloc::collections::BTreeMap;
use dross_abi::Error;

const MSI_ENABLE: u32 = 1;
const MSIX_ENABLE: u32 = 1 << 15;
const MSIX_MASK: u32 = 1 << 14;
const MSIX_TABLE_SIZE: u32 = 0x7ff;
const VECTOR_CONTROL: usize = 3;
const VECTOR_MASK: u32 = 1;
const MSI_MULTIPLE_ENABLE: u32 = 0x70;
const MSI_64BIT: u32 = 0x80;
const MSI_PER_VECTOR_MASK: u32 = 0x100;
const COMMAND: u16 = 4;
const BUS_MASTER: u32 = 1 << 2;

pub trait Config {
    fn read(&self, offset: u16, size: u8) -> u32;
    fn write(&self, offset: u16, size: u8, value: u32);
}

pub trait MsixTable {
    fn read(&self, entry: u16, word: usize) -> u32;
    fn write(&self, entry: u16, word: usize, value: u32);
}

fn mask_entry(table: &impl MsixTable, entry: u16) -> Result<(), Error> {
    let control = table.read(entry, VECTOR_CONTROL);
    if control == u32::MAX {
        return Err(Error::Busy);
    }
    if control & VECTOR_MASK == 0 {
        table.write(entry, VECTOR_CONTROL, control | VECTOR_MASK);
        let masked = table.read(entry, VECTOR_CONTROL);
        if masked == u32::MAX || masked & VECTOR_MASK == 0 {
            return Err(Error::Busy);
        }
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Msi,
    Msix(u16),
}

#[derive(Clone, Copy)]
pub struct Caps {
    pub msi: Option<u16>,
    pub msix: Option<u16>,
}

impl Caps {
    pub fn select(self, index: u64, indexed: bool) -> Result<Mode, Error> {
        if self.msix.is_some() && (indexed || self.msi.is_none()) {
            let index = u16::try_from(index).map_err(|_| Error::OutOfRange)?;
            return Ok(Mode::Msix(index));
        }
        if self.msi.is_none() {
            return Err(Error::NotFound);
        }
        if index != 0 {
            return Err(if self.msix.is_some() {
                Error::NotSupported
            } else {
                Error::OutOfRange
            });
        }
        Ok(Mode::Msi)
    }

    pub fn msix_control(self, cfg: &impl Config, index: u16) -> Result<(u16, u32), Error> {
        let offset = self.msix.ok_or(Error::NotFound)? + 2;
        let control = cfg.read(offset, 2);
        if control == u16::MAX as u32 {
            return Err(Error::Busy);
        }
        if u32::from(index) > control & MSIX_TABLE_SIZE {
            return Err(Error::OutOfRange);
        }
        Ok((offset, control))
    }

    fn enable_bits(self) -> impl Iterator<Item = (u16, u32)> {
        self.msi
            .map(|cap| (cap + 2, MSI_ENABLE))
            .into_iter()
            .chain(self.msix.map(|cap| (cap + 2, MSIX_ENABLE)))
    }

    fn disable(self, cfg: &impl Config) {
        for (offset, enable) in self.enable_bits() {
            clear(cfg, offset, enable);
        }
    }

    fn disabled(self, cfg: &impl Config) -> bool {
        self.enable_bits()
            .all(|(offset, enable)| control_is(cfg, offset, enable, 0))
    }
}

fn control_is(cfg: &impl Config, offset: u16, mask: u32, expected: u32) -> bool {
    let value = cfg.read(offset, 2);
    value != u16::MAX as u32 && value & mask == expected
}

fn clear(cfg: &impl Config, offset: u16, mask: u32) {
    let value = cfg.read(offset, 2);
    if value != u16::MAX as u32 {
        cfg.write(offset, 2, value & !mask);
    }
}

pub struct Lease<H> {
    pub owner: Option<usize>,
    pub domain: Option<H>,
    msi: Option<H>,
    msix: BTreeMap<u16, MsixRoute<H>>,
}

struct MsixRoute<H> {
    irq: H,
    /// Set only after the entry and its function have been enabled and verified.
    active: bool,
}

impl<H> Lease<H> {
    pub const fn new() -> Self {
        Self {
            owner: None,
            domain: None,
            msi: None,
            msix: BTreeMap::new(),
        }
    }

    pub fn routes(&self) -> impl Iterator<Item = &H> {
        self.msi
            .iter()
            .chain(self.msix.values().map(|entry| &entry.irq))
    }

    /// A failed readback leaves the entire lease available for a later retry.
    pub fn quiesce(&mut self, cfg: &impl Config, caps: Caps, release: bool) -> Result<(), Error> {
        if release {
            clear(cfg, COMMAND, BUS_MASTER);
        }
        caps.disable(cfg);
        if !caps.disabled(cfg) || release && !control_is(cfg, COMMAND, BUS_MASTER, 0) {
            return Err(Error::Busy);
        }
        // A disabled MSI-X function cannot send table entries. On the next
        // setup all entries with no active route will be individually masked
        // before opening the function, even if BAR decoding is off here.
        self.msi = None;
        self.msix.clear();
        if release {
            self.domain = None;
            self.owner = None;
        }
        Ok(())
    }

    pub fn replace_msi(
        &mut self,
        cfg: &impl Config,
        caps: Caps,
        route: H,
        address: u64,
        data: u32,
    ) -> Result<(), Error> {
        let cap = caps.msi.ok_or(Error::NotFound)?;
        caps.disable(cfg);
        if !caps.disabled(cfg) {
            return Err(Error::Busy);
        }
        let ctl = cfg.read(cap + 2, 2);
        if ctl == u16::MAX as u32 || ctl & MSI_ENABLE != 0 {
            return Err(Error::Busy);
        }
        let low = address as u32;
        let high = (address >> 32) as u32;
        let wide = ctl & MSI_64BIT != 0;
        if !wide && high != 0 || data > u16::MAX as u32 {
            return Err(Error::OutOfRange);
        }
        cfg.write(cap + 4, 4, low);
        let data_off = if wide {
            cfg.write(cap + 8, 4, high);
            cap + 12
        } else {
            cap + 8
        };
        cfg.write(data_off, 2, data);
        if cfg.read(cap + 4, 4) != low
            || wide && cfg.read(cap + 8, 4) != high
            || cfg.read(data_off, 2) != data
        {
            return Err(Error::Busy);
        }
        if ctl & MSI_PER_VECTOR_MASK != 0 {
            let mask_off = data_off + 4;
            let mask = cfg.read(mask_off, 4) & !VECTOR_MASK;
            cfg.write(mask_off, 4, mask);
            if cfg.read(mask_off, 4) != mask {
                return Err(Error::Busy);
            }
        }

        // The old message is disabled. Keep the new route even if the enable's
        // readback is inconclusive, since the function may already be using it.
        self.msix.clear();
        self.msi = Some(route);
        cfg.write(cap + 2, 2, ctl & !MSI_MULTIPLE_ENABLE | MSI_ENABLE);
        if !control_is(cfg, cap + 2, MSI_MULTIPLE_ENABLE | MSI_ENABLE, MSI_ENABLE) {
            return Err(Error::Busy);
        }
        Ok(())
    }

    pub fn replace_msix(
        &mut self,
        cfg: &impl Config,
        caps: Caps,
        table: &impl MsixTable,
        index: u16,
        route: H,
        address: u64,
        data: u32,
    ) -> Result<(), Error> {
        let (offset, control) = caps.msix_control(cfg, index)?;
        if let Some(msi) = caps.msi {
            clear(cfg, msi + 2, MSI_ENABLE);
            if !control_is(cfg, msi + 2, MSI_ENABLE, 0) {
                return Err(Error::Busy);
            }
        }
        cfg.write(offset, 2, control | MSIX_MASK);
        if !control_is(cfg, offset, MSIX_MASK, MSIX_MASK) {
            return Err(Error::Busy);
        }

        // Adopt the table under Function Mask. Check unowned entries before
        // masking the selected entry so a failure leaves its existing state.
        let unowned = (0..=(control & MSIX_TABLE_SIZE) as u16).filter(|&other| {
            other != index && !self.msix.get(&other).is_some_and(|entry| entry.active)
        });
        for other in unowned {
            mask_entry(table, other)?;
        }
        // From the first attempt to change the target, keep its previous route
        // in custody and require a verified mask before another call can retire it.
        if let Some(entry) = self.msix.get_mut(&index) {
            entry.active = false;
        }
        mask_entry(table, index)?;
        let words = [address as u32, (address >> 32) as u32, data];
        for (word, value) in words.into_iter().enumerate() {
            table.write(index, word, value);
        }
        if words
            .into_iter()
            .enumerate()
            .any(|(word, value)| table.read(index, word) != value)
        {
            return Err(Error::Busy);
        }

        // Every abandoned entry and the entry being replaced are now masked.
        // Keep the new route from the first attempt to unmask it.
        self.msi = None;
        self.msix.retain(|_, entry| entry.active);
        self.msix.insert(
            index,
            MsixRoute {
                irq: route,
                active: false,
            },
        );
        table.write(index, VECTOR_CONTROL, 0);
        if table.read(index, VECTOR_CONTROL) & VECTOR_MASK != 0 {
            return Err(Error::Busy);
        }
        cfg.write(offset, 2, (control | MSIX_ENABLE) & !MSIX_MASK);
        if !control_is(cfg, offset, MSIX_ENABLE | MSIX_MASK, MSIX_ENABLE) {
            return Err(Error::Busy);
        }
        self.msix.get_mut(&index).unwrap().active = true;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;
    use core::cell::{Cell, RefCell};

    const MSI: u16 = 0x50;
    const MSIX: u16 = 0x70;
    const BOTH: Caps = Caps {
        msi: Some(MSI),
        msix: Some(MSIX),
    };
    const ADDRESS: u64 = 0x1234_fee0_0000;
    const DATA: u32 = 0x40;

    #[derive(Debug, PartialEq, Eq)]
    enum Op {
        Read(u16, u32),
        Write(u16, u32),
        TableRead(u16, usize, u32),
        TableWrite(u16, usize, u32),
        Drop(&'static str),
    }

    #[derive(Default)]
    struct Device {
        registers: RefCell<BTreeMap<u16, u32>>,
        refused: Cell<Option<(u16, u32)>>,
        missing: Cell<Option<u16>>,
        trace: RefCell<Vec<Op>>,
        missing_after: Cell<Option<(u16, u32)>>,
        entries: RefCell<[[u32; 4]; 3]>,
        table_refused: Cell<Option<(u16, usize, u32)>>,
    }

    impl Device {
        fn active() -> Self {
            Self {
                registers: RefCell::new(BTreeMap::from([
                    (COMMAND, BUS_MASTER),
                    (MSI + 2, MSI_ENABLE | MSI_64BIT),
                    (MSIX + 2, MSIX_ENABLE),
                ])),
                ..Self::default()
            }
        }

        fn lease(&self) -> Lease<Route<'_>> {
            Lease {
                owner: Some(7),
                domain: Some(Route(self, "domain")),
                msi: Some(Route(self, "old")),
                msix: BTreeMap::new(),
            }
        }

        fn before(&self, first: Op, second: Op) {
            let trace = self.trace.borrow();
            let position = |op| {
                trace
                    .iter()
                    .position(|item| *item == op)
                    .unwrap_or_else(|| panic!("{op:?}: {trace:?}"))
            };
            assert!(position(first) < position(second), "{trace:?}");
        }
    }

    impl Config for Device {
        fn read(&self, offset: u16, size: u8) -> u32 {
            let v = if self.missing.get() == Some(offset) {
                assert_eq!(size, 2);
                u16::MAX as u32
            } else {
                self.registers.borrow().get(&offset).copied().unwrap_or(0)
            };
            self.trace.borrow_mut().push(Op::Read(offset, v));
            v
        }

        fn write(&self, offset: u16, _: u8, value: u32) {
            self.trace.borrow_mut().push(Op::Write(offset, value));
            if self.refused.get() != Some((offset, value)) {
                self.registers.borrow_mut().insert(offset, value);
            }
            if self.missing_after.get() == Some((offset, value)) {
                self.missing.set(Some(offset));
            }
        }
    }

    impl MsixTable for Device {
        fn read(&self, entry: u16, word: usize) -> u32 {
            let value = self.entries.borrow()[usize::from(entry)][word];
            self.trace
                .borrow_mut()
                .push(Op::TableRead(entry, word, value));
            value
        }

        fn write(&self, entry: u16, word: usize, value: u32) {
            self.trace
                .borrow_mut()
                .push(Op::TableWrite(entry, word, value));
            if self.table_refused.get() != Some((entry, word, value)) {
                self.entries.borrow_mut()[usize::from(entry)][word] = value;
            }
        }
    }

    struct Route<'a>(&'a Device, &'static str);
    impl Drop for Route<'_> {
        fn drop(&mut self) {
            self.0.trace.borrow_mut().push(Op::Drop(self.1));
        }
    }

    #[test]
    fn release_keeps_owner_domain_and_routes_on_each_refused_disable_and_allows_retry() {
        for refused in [(COMMAND, 0), (MSI + 2, MSI_64BIT), (MSIX + 2, 0)] {
            let device = Device::active();
            let mut lease = device.lease();
            device.refused.set(Some(refused));
            assert_eq!(lease.quiesce(&device, BOTH, true), Err(Error::Busy));
            assert_eq!(lease.owner, Some(7));
            assert!(lease.domain.is_some());
            assert_eq!(lease.routes().count(), 1);
            assert!(
                !device
                    .trace
                    .borrow()
                    .iter()
                    .any(|op| matches!(op, Op::Drop(_)))
            );

            device.refused.set(None);
            assert_eq!(lease.quiesce(&device, BOTH, true), Ok(()));
            assert_eq!(lease.owner, None);
            assert!(lease.domain.is_none());
            assert!(lease.routes().next().is_none());
            for readback in [
                Op::Read(COMMAND, 0),
                Op::Read(MSI + 2, MSI_64BIT),
                Op::Read(MSIX + 2, 0),
            ] {
                device.before(readback, Op::Drop("old"));
            }
            device.before(Op::Drop("old"), Op::Drop("domain"));
        }
    }

    #[test]
    fn direct_disable_reports_busy_and_keeps_routes_until_both_controls_read_disabled() {
        let device = Device::active();
        let mut lease = device.lease();
        device.refused.set(Some((MSIX + 2, 0)));
        assert_eq!(lease.quiesce(&device, BOTH, false), Err(Error::Busy));
        assert_eq!(lease.routes().count(), 1);
        device.refused.set(None);
        assert_eq!(lease.quiesce(&device, BOTH, false), Ok(()));
        assert_eq!(lease.owner, Some(7));
        assert!(lease.domain.is_some());
        assert!(lease.routes().next().is_none());
        assert_eq!(device.registers.borrow()[&COMMAND], BUS_MASTER);
        device.before(Op::Read(MSIX + 2, 0), Op::Drop("old"));
    }

    #[test]
    fn missing_config_readback_keeps_routes() {
        let device = Device::active();
        let mut lease = device.lease();
        device.missing.set(Some(MSI + 2));
        assert_eq!(lease.quiesce(&device, BOTH, false), Err(Error::Busy));
        assert_eq!(lease.routes().count(), 1);
    }

    #[test]
    fn replacement_refusal_drops_only_the_unused_candidate_and_never_rewrites_the_address() {
        let device = Device::active();
        let mut lease = device.lease();
        device.refused.set(Some((MSI + 2, MSI_64BIT)));
        assert_eq!(
            lease.replace_msi(&device, BOTH, Route(&device, "candidate"), ADDRESS, DATA),
            Err(Error::Busy)
        );
        assert_eq!(lease.routes().next().unwrap().1, "old");
        assert!(device.trace.borrow().contains(&Op::Drop("candidate")));
        assert!(!device.registers.borrow().contains_key(&(MSI + 4)));
    }

    #[test]
    fn replacement_verifies_message_before_retiring_the_old_route() {
        let device = Device::active();
        let mut lease = device.lease();
        device.refused.set(Some((MSI + 12, DATA)));
        assert_eq!(
            lease.replace_msi(&device, BOTH, Route(&device, "unused"), ADDRESS, DATA),
            Err(Error::Busy)
        );
        assert_eq!(lease.routes().next().unwrap().1, "old");
        assert_eq!(device.registers.borrow()[&(MSI + 2)], MSI_64BIT);

        device.refused.set(None);
        assert_eq!(
            lease.replace_msi(&device, BOTH, Route(&device, "new"), ADDRESS, DATA),
            Ok(())
        );
        assert_eq!(lease.routes().next().unwrap().1, "new");
        device.before(Op::Read(MSI + 12, DATA), Op::Drop("old"));
        device.before(Op::Drop("old"), Op::Write(MSI + 2, MSI_64BIT | MSI_ENABLE));
    }

    #[test]
    fn replacement_keeps_the_new_route_if_enable_readback_fails() {
        let device = Device::active();
        let mut lease = device.lease();
        device.refused.set(Some((MSI + 2, MSI_64BIT | MSI_ENABLE)));
        assert_eq!(
            lease.replace_msi(&device, BOTH, Route(&device, "new"), ADDRESS, DATA),
            Err(Error::Busy)
        );
        assert_eq!(lease.routes().next().unwrap().1, "new");
        device.refused.set(None);
        assert_eq!(lease.quiesce(&device, BOTH, false), Ok(()));
        assert!(device.trace.borrow().contains(&Op::Drop("new")));
    }

    #[test]
    fn indexed_requests_prefer_msix_and_msi_only_accepts_zero() {
        let msi_only = Caps {
            msi: Some(MSI),
            msix: None,
        };
        assert_eq!(BOTH.select(0, false), Ok(Mode::Msi));
        assert_eq!(BOTH.select(0, true), Ok(Mode::Msix(0)));
        assert_eq!(BOTH.select(1, true), Ok(Mode::Msix(1)));
        let msix_only = Caps {
            msi: None,
            msix: Some(MSIX),
        };
        assert_eq!(msix_only.select(2, false), Ok(Mode::Msix(2)));
        assert_eq!(msi_only.select(0, true), Ok(Mode::Msi));
        assert_eq!(msi_only.select(1, true), Err(Error::OutOfRange));
        assert_eq!(
            BOTH.msix_control(&Device::active(), 1),
            Err(Error::OutOfRange)
        );
    }

    #[test]
    fn legacy_nonzero_index_on_dual_capability_does_not_switch_an_active_msi_route() {
        let device = Device::active();
        let lease = device.lease();
        assert_eq!(BOTH.select(0, false), Ok(Mode::Msi));
        assert_eq!(BOTH.select(1, false), Err(Error::NotSupported));
        assert!(device.trace.borrow().is_empty());
        assert_eq!(lease.routes().next().unwrap().1, "old");
        assert_ne!(Config::read(&device, MSI + 2, 2) & MSI_ENABLE, 0);
    }

    #[test]
    fn plain_msi_checks_vector_zero_unmask_and_preserves_other_mask_bits() {
        let device = Device::active();
        let mut lease = device.lease();
        let control = MSI_64BIT | MSI_PER_VECTOR_MASK;
        let mask = MSI + 16;
        device
            .registers
            .borrow_mut()
            .extend([(MSI + 2, control | MSI_ENABLE), (mask, 0b1011)]);
        device.refused.set(Some((mask, 0b1010)));
        assert_eq!(
            lease.replace_msi(&device, BOTH, Route(&device, "unused"), ADDRESS, DATA),
            Err(Error::Busy)
        );
        assert_eq!(lease.routes().next().unwrap().1, "old");
        assert_eq!(Config::read(&device, MSI + 2, 2), control);
        device.refused.set(None);
        lease
            .replace_msi(&device, BOTH, Route(&device, "new"), ADDRESS, DATA)
            .unwrap();
        assert_eq!(Config::read(&device, mask, 4), 0b1010);
        device.before(
            Op::Read(mask, 0b1010),
            Op::Write(MSI + 2, control | MSI_ENABLE),
        );
    }

    fn msix_device() -> Device {
        let device = Device::active();
        // Three vectors with firmware table contents left unmasked.
        device
            .registers
            .borrow_mut()
            .insert(MSIX + 2, MSIX_ENABLE | 2);
        device
    }

    fn msix<'a>(
        lease: &mut Lease<Route<'a>>,
        device: &'a Device,
        index: u16,
        name: &'static str,
    ) -> Result<(), Error> {
        lease.replace_msix(
            device,
            BOTH,
            device,
            index,
            Route(device, name),
            ADDRESS,
            DATA,
        )
    }

    fn entry_masks(device: &Device) -> [u32; 3] {
        device.entries.borrow().map(|entry| entry[VECTOR_CONTROL])
    }

    #[test]
    fn msix_adopts_under_function_mask_and_masks_every_unowned_entry_before_enabling() {
        let device = msix_device();
        let mut lease = Lease::new();
        assert_eq!(msix(&mut lease, &device, 1, "entry1"), Ok(()));
        assert_eq!(entry_masks(&device), [1, 0, 1]);
        let function_mask = Op::Read(MSIX + 2, MSIX_ENABLE | MSIX_MASK | 2);
        let global_enable = Op::Write(MSIX + 2, MSIX_ENABLE | 2);
        for entry in [0, 1, 2] {
            device.before(
                Op::Read(MSIX + 2, MSIX_ENABLE | MSIX_MASK | 2),
                Op::TableWrite(entry, VECTOR_CONTROL, 1),
            );
            device.before(
                Op::TableRead(entry, VECTOR_CONTROL, 1),
                Op::Write(MSIX + 2, MSIX_ENABLE | 2),
            );
        }
        device.before(function_mask, global_enable);
        assert_eq!(lease.routes().next().unwrap().1, "entry1");
    }

    #[test]
    fn msix_replaces_only_the_selected_entry_and_keeps_live_siblings() {
        let device = msix_device();
        let mut lease = Lease::new();
        msix(&mut lease, &device, 0, "old0").unwrap();
        msix(&mut lease, &device, 1, "live1").unwrap();
        device.trace.borrow_mut().clear();
        msix(&mut lease, &device, 0, "new0").unwrap();
        assert_eq!(entry_masks(&device), [0, 0, 1]);
        assert_eq!(
            lease.routes().map(|r| r.1).collect::<Vec<_>>(),
            ["new0", "live1"]
        );
        device.before(Op::TableRead(0, VECTOR_CONTROL, 1), Op::Drop("old0"));
        device.before(Op::TableRead(0, 2, DATA), Op::Drop("old0"));
        device.before(Op::Drop("old0"), Op::TableWrite(0, VECTOR_CONTROL, 0));
    }

    #[test]
    fn msix_direct_disable_and_release_never_reopen_entries_from_the_retired_lease() {
        for release in [false, true] {
            let device = msix_device();
            let mut lease = device.lease();
            msix(&mut lease, &device, 0, "entry0").unwrap();
            msix(&mut lease, &device, 2, "entry2").unwrap();
            device.trace.borrow_mut().clear();
            device.refused.set(Some((MSIX + 2, 2)));
            assert_eq!(lease.quiesce(&device, BOTH, release), Err(Error::Busy));
            assert_eq!(lease.routes().count(), 2);
            device.refused.set(None);
            lease.quiesce(&device, BOTH, release).unwrap();
            assert_eq!(entry_masks(&device), [0, 1, 0]);
            device.before(Op::Read(MSIX + 2, 2), Op::Drop("entry0"));
            assert_eq!(lease.routes().count(), 0);
            assert_eq!(lease.owner, if release { None } else { Some(7) });
            msix(&mut lease, &device, 1, "new-lease").unwrap();
            assert_eq!(entry_masks(&device), [1, 0, 1]);
        }
    }

    #[test]
    fn msix_refused_function_or_entry_mask_keeps_the_previous_route() {
        let device = msix_device();
        let mut lease = Lease::new();
        msix(&mut lease, &device, 0, "old0").unwrap();
        device.trace.borrow_mut().clear();
        device
            .refused
            .set(Some((MSIX + 2, MSIX_ENABLE | MSIX_MASK | 2)));
        assert_eq!(msix(&mut lease, &device, 0, "unused"), Err(Error::Busy));
        assert!(
            !device
                .trace
                .borrow()
                .iter()
                .any(|op| matches!(op, Op::TableWrite(..)))
        );
        device.refused.set(None);
        device.table_refused.set(Some((0, VECTOR_CONTROL, 1)));
        assert_eq!(
            msix(&mut lease, &device, 0, "unused-again"),
            Err(Error::Busy)
        );
        assert_eq!(lease.routes().next().unwrap().1, "old0");
        assert_ne!(Config::read(&device, MSIX + 2, 2) & MSIX_MASK, 0);
        assert!(!device.trace.borrow().contains(&Op::Drop("old0")));
    }

    #[test]
    fn msix_adoption_failure_preserves_the_target_and_a_later_retry_keeps_it_active() {
        let device = msix_device();
        let mut lease = Lease::new();
        msix(&mut lease, &device, 0, "old0").unwrap();
        device.entries.borrow_mut()[2][VECTOR_CONTROL] = u32::MAX;
        device.trace.borrow_mut().clear();
        assert_eq!(msix(&mut lease, &device, 0, "unused"), Err(Error::Busy));
        assert_eq!(entry_masks(&device)[0], 0);
        assert!(
            !device
                .trace
                .borrow()
                .contains(&Op::TableWrite(0, VECTOR_CONTROL, 1))
        );

        device.entries.borrow_mut()[2][VECTOR_CONTROL] = 1;
        msix(&mut lease, &device, 1, "live1").unwrap();
        assert_eq!(entry_masks(&device), [0, 0, 1]);
        assert_eq!(
            lease.routes().map(|r| r.1).collect::<Vec<_>>(),
            ["old0", "live1"]
        );
    }

    #[test]
    fn msix_unknown_target_mask_retains_its_handle_and_requires_confirmation_on_retry() {
        let device = msix_device();
        let mut lease = Lease::new();
        msix(&mut lease, &device, 0, "old0").unwrap();
        device.entries.borrow_mut()[0][VECTOR_CONTROL] = u32::MAX;
        assert_eq!(msix(&mut lease, &device, 0, "unused"), Err(Error::Busy));
        assert_eq!(lease.routes().next().unwrap().1, "old0");

        device.entries.borrow_mut()[0][VECTOR_CONTROL] = 0;
        device.trace.borrow_mut().clear();
        msix(&mut lease, &device, 1, "live1").unwrap();
        assert_eq!(entry_masks(&device), [1, 0, 1]);
        device.before(Op::TableRead(0, VECTOR_CONTROL, 1), Op::Drop("old0"));
        device.before(Op::Drop("old0"), Op::Write(MSIX + 2, MSIX_ENABLE | 2));
    }

    #[test]
    fn msix_uncertain_programming_holds_routes_and_remasks_abandoned_entries_before_reopening() {
        let device = msix_device();
        let mut lease = Lease::new();
        msix(&mut lease, &device, 0, "old0").unwrap();
        device.table_refused.set(Some((0, 2, DATA + 1)));
        let partial = lease.replace_msix(
            &device,
            BOTH,
            &device,
            0,
            Route(&device, "unusable"),
            ADDRESS,
            DATA + 1,
        );
        assert_eq!(partial, Err(Error::Busy));
        assert_eq!(entry_masks(&device)[0], 1);
        assert_eq!(lease.routes().next().unwrap().1, "old0");

        device.table_refused.set(None);
        device.missing_after.set(Some((MSIX + 2, MSIX_ENABLE | 2)));
        assert_eq!(msix(&mut lease, &device, 0, "uncertain0"), Err(Error::Busy));
        assert_eq!(entry_masks(&device)[0], 0);
        assert_eq!(lease.routes().next().unwrap().1, "uncertain0");

        device.missing_after.set(None);
        device.missing.set(None);
        device.trace.borrow_mut().clear();
        msix(&mut lease, &device, 1, "live1").unwrap();
        assert_eq!(entry_masks(&device), [1, 0, 1]);
        device.before(Op::TableRead(0, VECTOR_CONTROL, 1), Op::Drop("uncertain0"));
        device.before(Op::Drop("uncertain0"), Op::Write(MSIX + 2, MSIX_ENABLE | 2));
    }
}
