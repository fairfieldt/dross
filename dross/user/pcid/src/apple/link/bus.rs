// SPDX-License-Identifier: GPL-2.0-or-later
//! One fixed type-1 bridge bus assignment, not a PCI allocator.
//! fc0a0695 pci_regs.h/probe.c preserve the secondary latency byte and write
//! all three bus fields together. The validated J413 port permits only bus 1.
use super::*;
use crate::apple::{Header, ROOT_BDF, ReadHost};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BusProof {
    pub before: Header,
    pub after: Header,
    pub msi_config: u32,
    pub routes: [u32; RID2SID_ENTRIES],
    pub assigned: bool,
    pub started_ns: u64,
    pub finished_ns: u64,
}

fn fixed_bridge(header: Header) -> bool {
    header.vendor() == 0x106b
        && header.device() == 0x100c
        && header.class() == 0x060400
        && header.header_type() == 1
        && header.bus_master_enabled() == Some(false)
}

/// Keep the older read-only inspector's general bus scope unchanged. This
/// carrier requires the narrower root identity and exact fixed tuple again
/// immediately before downstream discovery.
pub(super) fn inventory(
    host: &mut impl ReadHost,
) -> Result<crate::apple::Inventory, crate::apple::Error> {
    use crate::apple::{self, Inventory, PortState};
    let port = PortState::read(host)?;
    let mut out = Inventory {
        port,
        blocked: port.block(),
        root: None,
        wifi: None,
        bluetooth: None,
        wifi_caps: alloc::vec::Vec::new(),
    };
    if out.blocked.is_some() {
        return Ok(out);
    }
    let root = Header::read(host, ROOT_BDF)?;
    if !fixed_bridge(root) || root.words[6] & 0x00ffffff != ROOT_BUS_NUMBERS {
        return Err(apple::Error::BridgeBus);
    }
    out.root = Some(root);
    let port = PortState::read(host)?;
    if let Some(reason) = port.block() {
        out.port = port;
        out.blocked = Some(reason);
        return Ok(out);
    }
    let wifi = Header::read(host, apple::WIFI_BDF)?;
    out.wifi = Some(wifi);
    let bluetooth = Header::read(host, apple::BT_BDF)?;
    out.bluetooth = Some(bluetooth);
    if !wifi.absent() {
        wifi.validate_endpoint(apple::WIFI_BDF)?;
        out.wifi_caps = apple::capabilities(host, apple::WIFI_BDF, wifi)?;
    }
    if !bluetooth.absent() {
        bluetooth.validate_endpoint(apple::BT_BDF)?;
    }
    Ok(out)
}

impl<H: Hardware + ReadHost> Engine<H> {
    /// No endpoint is read until this succeeds. Failure after a possibly
    /// effective store retains the whole group; no rollback or retry exists.
    pub fn number_root_bus(&mut self, deadline: u64) -> Result<BusProof, Failure> {
        if self.phase != Phase::Complete {
            return Err(self.failure(Fault::Reused));
        }
        if self.deadline != Some(deadline) {
            return Err(self.failure(Fault::Deadline));
        }
        self.phase = Phase::Numbering;
        self.number_inner(deadline)
            .map_err(|fault| self.failure(fault))
    }

    fn root_header(&mut self, deadline: u64) -> Result<Header, Fault> {
        let mut words = [0; 16];
        for (index, word) in words.iter_mut().enumerate() {
            *word = self.checked(deadline, |h| {
                h.config32(ROOT_BDF, (index * 4) as u16)
                    .map_err(|_| Fault::Bridge)
            })?;
        }
        Ok(Header { words })
    }

    fn number_inner(&mut self, deadline: u64) -> Result<BusProof, Fault> {
        let started_ns = self.time(deadline)?;
        if deadline == u64::MAX || deadline - started_ns > MAX_RUN_NS {
            return Err(Fault::Deadline);
        }
        if self.port(deadline)?.block().is_some() {
            return Err(Fault::Hardware);
        }
        let before = self.root_header(deadline)?;
        if !fixed_bridge(before) {
            return Err(Fault::Bridge);
        }
        let buses = before.words[6];
        let tuple = buses & 0x00ffffff;
        if tuple != 0 && tuple != ROOT_BUS_NUMBERS {
            return Err(Fault::Bridge);
        }
        let msi_config = self.checked(deadline, |h| h.read(Register::MsiConfig))?;
        if msi_config == u32::MAX {
            return Err(Fault::Readback);
        }
        let mut routes = [0; RID2SID_ENTRIES];
        for (index, word) in routes.iter_mut().enumerate() {
            *word = self.checked(deadline, |h| h.route(index))?;
            if *word & (1 << 31) != 0 {
                return Err(Fault::LiveRoute);
            }
        }
        // A changed link must not be followed by a config store, even if all
        // previously sampled bridge/control fields were acceptable.
        if self.port(deadline)?.block().is_some() {
            return Err(Fault::Hardware);
        }
        let assigned = tuple == 0;
        if assigned {
            self.apply(Action::NumberRootBus { before: buses }, deadline)?;
        }
        let after = self.root_header(deadline)?;
        if !fixed_bridge(after)
            || after.words[6] != ((buses & 0xff000000) | ROOT_BUS_NUMBERS)
            || after.command() != before.command()
            || after.words[4..6] != before.words[4..6]
            || self.checked(deadline, |h| h.read(Register::MsiConfig))? != msi_config
        {
            return Err(Fault::Bridge);
        }
        for (index, expected) in routes.iter().enumerate() {
            if self.checked(deadline, |h| h.route(index))? != *expected {
                return Err(Fault::LiveRoute);
            }
        }
        if self.port(deadline)?.block().is_some() {
            return Err(Fault::Hardware);
        }
        let finished_ns = self.time(deadline)?;
        self.phase = Phase::Numbered;
        Ok(BusProof {
            before,
            after,
            msi_config,
            routes,
            assigned,
            started_ns,
            finished_ns,
        })
    }
}
