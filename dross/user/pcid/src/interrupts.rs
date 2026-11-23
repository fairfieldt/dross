//! PCI message interrupt lifecycle, with configuration readback before handle retirement.
use alloc::vec::Vec;
use dross_abi::Error;

pub const MSI_ENABLE: u32 = 1;
pub const MSIX_ENABLE: u32 = 1 << 15;
pub const MSIX_MASK: u32 = 1 << 14;
const MSI_MULTIPLE_ENABLE: u32 = 0x70;
const MSI_64BIT: u32 = 0x80;
const COMMAND: u16 = 4;
const BUS_MASTER: u32 = 1 << 2;

pub trait Config {
    fn read(&self, offset: u16, size: u8) -> u32;
    fn write(&self, offset: u16, size: u8, value: u32);
}

#[derive(Clone, Copy)]
pub struct Caps {
    pub msi: Option<u16>,
    pub msix: Option<u16>,
}

impl Caps {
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

pub fn control_is(cfg: &impl Config, offset: u16, mask: u32, expected: u32) -> bool {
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
    pub irqs: Vec<H>,
}

impl<H> Lease<H> {
    pub const fn new() -> Self {
        Self {
            owner: None,
            domain: None,
            irqs: Vec::new(),
        }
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
        self.irqs.clear();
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

        // The old message is disabled. Keep the new route even if the enable's
        // readback is inconclusive, since the function may already be using it.
        self.irqs.clear();
        self.irqs.push(route);
        cfg.write(cap + 2, 2, ctl & !MSI_MULTIPLE_ENABLE | MSI_ENABLE);
        if !control_is(cfg, cap + 2, MSI_MULTIPLE_ENABLE | MSI_ENABLE, MSI_ENABLE) {
            return Err(Error::Busy);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::collections::BTreeMap;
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
        Drop(&'static str),
    }

    #[derive(Default)]
    struct Device {
        registers: RefCell<BTreeMap<u16, u32>>,
        refused: Cell<Option<(u16, u32)>>,
        missing: Cell<Option<u16>>,
        trace: RefCell<Vec<Op>>,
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
                irqs: alloc::vec![Route(self, "old")],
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
            assert_eq!(lease.irqs.len(), 1);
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
            assert!(lease.irqs.is_empty());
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
        assert_eq!(lease.irqs.len(), 1);
        device.refused.set(None);
        assert_eq!(lease.quiesce(&device, BOTH, false), Ok(()));
        assert_eq!(lease.owner, Some(7));
        assert!(lease.domain.is_some());
        assert!(lease.irqs.is_empty());
        assert_eq!(device.registers.borrow()[&COMMAND], BUS_MASTER);
        device.before(Op::Read(MSIX + 2, 0), Op::Drop("old"));
    }

    #[test]
    fn missing_config_readback_keeps_routes() {
        let device = Device::active();
        let mut lease = device.lease();
        device.missing.set(Some(MSI + 2));
        assert_eq!(lease.quiesce(&device, BOTH, false), Err(Error::Busy));
        assert_eq!(lease.irqs.len(), 1);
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
        assert_eq!(lease.irqs[0].1, "old");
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
        assert_eq!(lease.irqs[0].1, "old");
        assert_eq!(device.registers.borrow()[&(MSI + 2)], MSI_64BIT);

        device.refused.set(None);
        assert_eq!(
            lease.replace_msi(&device, BOTH, Route(&device, "new"), ADDRESS, DATA),
            Ok(())
        );
        assert_eq!(lease.irqs[0].1, "new");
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
        assert_eq!(lease.irqs[0].1, "new");
        device.refused.set(None);
        assert_eq!(lease.quiesce(&device, BOTH, false), Ok(()));
        assert!(device.trace.borrow().contains(&Op::Drop("new")));
    }
}
