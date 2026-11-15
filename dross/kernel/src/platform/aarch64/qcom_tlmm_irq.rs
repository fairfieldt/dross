// SPDX-License-Identifier: GPL-2.0-only
//! The SDM845 TLMM's summary interrupt (INTID 240) as a cascaded interrupt controller: the kernel holds the line and
//! delivers each pin's interrupt through IRQ_BIND like any other (design: interrupt controllers stay in the kernel).
//!
//! Two kinds of consumer:
//! - A pin (`PIN_SOURCE_BASE + pin`, for a pin `register` admitted: the touchscreen's attention line). Its driver
//!   sets the pin's trigger (INTR_CFG detection, polarity, target, raw status) with the interrupt off; binding clears
//!   its status and turns it on. When it fires the kernel turns the pin's interrupt off and signals; the driver's ack
//!   clears the status and turns it on again, so a level that is still asserted fires again. Closing the last handle
//!   turns it off and clears its status: a dead driver leaves nothing asserting the summary.
//! - The whole summary (`SUMMARY`, as phone-buttonsd binds it today), for the pins qcom_pmic arms (the slider and the
//!   hall sensor, qcom_tlmm::TABLE). When one of them fires the summary consumer is signalled and the line stays masked
//!   until it acks, as a plain GIC binding would.
//! A fire no consumer explains leaves the line masked until the next ack or bind, so a pin nobody owns can't storm.
use crate::ipc::Notification;
use alloc::{sync::Arc, vec::Vec};
use core::sync::atomic::{AtomicU64, Ordering};
use dross_abi::{Error, io};
use spin::Mutex;

/// The summary line.
pub(crate) const SUMMARY: u32 = qcom_tlmm::SUMMARY_INTID;
/// A pin's interrupt source: this plus its TLMM number.
pub(crate) const PIN_SOURCE_BASE: u32 = 0x1_0000;
const INTR_CFG: u64 = 8;
const INTR_STATUS: u64 = 0xc;

struct Consumer {
    id: u64,
    notification: Arc<Notification>,
    bits: u64,
    /// Signalled and not yet acknowledged.
    pending: bool,
}
struct Pin {
    pin: u8,
    /// Kernel mapping of the pin's page.
    page: u64,
    consumer: Option<Consumer>,
}
struct Cascade {
    pins: Vec<Pin>,
    /// The pages of the pins the summary consumer is for.
    summary_pins: Vec<u64>,
    summary: Option<Consumer>,
    /// A fire nobody explained: masked until an ack or a bind.
    stalled: bool,
}
static CASCADE: Mutex<Option<Cascade>> = Mutex::new(None);
static NEXT_ID: AtomicU64 = AtomicU64::new(1);
/// Fires that no consumer explained (read by `unexplained`).
static UNEXPLAINED: AtomicU64 = AtomicU64::new(0);

/// Take the summary line: `pins` are (TLMM number, physical page) of the pins a driver may bind one by one, and the
/// summary consumer gets the qcom_tlmm::TABLE pins. The line stays off until a consumer binds.
pub(super) fn register(pins: &[(u8, u64)]) -> Result<(), Error> {
    let mut cascade = CASCADE.lock();
    if cascade.is_some() {
        return Err(Error::Busy);
    }
    crate::irq::cascade_route(SUMMARY)?;
    let summary_pins = qcom_tlmm::TABLE
        .iter()
        .map(|row| qcom_tlmm::address(row.pin, qcom_tlmm::CTL).map(|page| crate::mem::map_mmio(page, 4096)))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| Error::NotSupported)?;
    let pins = pins
        .iter()
        .map(|&(pin, page)| Pin { pin, page: crate::mem::map_mmio(page, 4096), consumer: None })
        .collect();
    *cascade = Some(Cascade { pins, summary_pins, summary: None, stalled: false });
    Ok(())
}

pub(crate) fn owns(source: u32) -> bool {
    source == SUMMARY && CASCADE.lock().is_some()
}

fn active(page: u64) -> bool {
    io::read32(page + INTR_CFG) & 1 != 0 && io::read32(page + INTR_STATUS) & 1 != 0
}
fn pin_on(page: u64) {
    io::write32(page + INTR_STATUS, io::read32(page + INTR_STATUS) & !1);
    io::write32(page + INTR_CFG, io::read32(page + INTR_CFG) | 1);
}
fn pin_off(page: u64) {
    io::write32(page + INTR_CFG, io::read32(page + INTR_CFG) & !1);
    io::write32(page + INTR_STATUS, io::read32(page + INTR_STATUS) & !1);
}

impl Cascade {
    fn any_consumer(&self) -> bool {
        self.summary.is_some() || self.pins.iter().any(|p| p.consumer.is_some())
    }
    /// The line is on while someone listens and nothing is waiting for the summary consumer's ack.
    fn update_line(&self) {
        let on = self.any_consumer() && !self.stalled && !self.summary.as_ref().is_some_and(|s| s.pending);
        crate::irq::cascade_line(SUMMARY, on);
    }
}

/// The line fired (it is masked; the GIC has had its EOI). Returns whether to unmask it now.
pub(crate) fn fire() -> bool {
    let mut signals: [Option<(Arc<Notification>, u64)>; 8] = Default::default();
    let mut count = 0;
    let unmask = {
        let mut guard = CASCADE.lock();
        let Some(cascade) = guard.as_mut() else { return false };
        let mut explained = false;
        for pin in &mut cascade.pins {
            let Some(consumer) = pin.consumer.as_mut() else { continue };
            if active(pin.page) {
                // Off at the pin, so it stops asserting the summary until its driver acks.
                io::write32(pin.page + INTR_CFG, io::read32(pin.page + INTR_CFG) & !1);
                explained = true;
                if !consumer.pending && count < signals.len() {
                    consumer.pending = true;
                    signals[count] = Some((consumer.notification.clone(), consumer.bits));
                    count += 1;
                }
            }
        }
        let summary_pins = &cascade.summary_pins;
        if summary_pins.iter().any(|&page| active(page)) {
            explained = true;
            if let Some(summary) = cascade.summary.as_mut() {
                if !summary.pending && count < signals.len() {
                    summary.pending = true;
                    signals[count] = Some((summary.notification.clone(), summary.bits));
                }
            } else {
                cascade.stalled = true;
            }
        }
        if !explained {
            cascade.stalled = true;
            UNEXPLAINED.fetch_add(1, Ordering::Relaxed);
        }
        !cascade.stalled && !cascade.summary.as_ref().is_some_and(|s| s.pending)
    };
    for (notification, bits) in signals.into_iter().flatten() {
        notification.signal(bits);
    }
    unmask
}


/// One consumer's binding; dropping it unbinds.
pub(crate) struct Binding {
    id: u64,
}

/// `Some` if this source is the cascade's: the summary while the cascade is registered, or a pin source.
pub(crate) fn bind(source: u32, notification: &Arc<Notification>, bits: u64) -> Option<Result<Binding, Error>> {
    let is_pin = source >= PIN_SOURCE_BASE;
    if !is_pin && source != SUMMARY {
        return None;
    }
    let mut guard = CASCADE.lock();
    let Some(cascade) = guard.as_mut() else {
        return if is_pin { Some(Err(Error::NotFound)) } else { None };
    };
    if bits == 0 {
        return Some(Err(Error::InvalidArgs));
    }
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let consumer = Consumer { id, notification: notification.clone(), bits, pending: false };
    if is_pin {
        let Some(pin) = cascade.pins.iter_mut().find(|p| u32::from(p.pin) + PIN_SOURCE_BASE == source) else {
            return Some(Err(Error::NotFound));
        };
        if pin.consumer.is_some() {
            return Some(Err(Error::Busy));
        }
        pin_on(pin.page);
        pin.consumer = Some(consumer);
    } else {
        if cascade.summary.is_some() {
            return Some(Err(Error::Busy));
        }
        cascade.summary = Some(consumer);
    }
    cascade.stalled = false;
    cascade.update_line();
    Some(Ok(Binding { id }))
}

impl Binding {
    pub(crate) fn ack(&self) {
        let mut guard = CASCADE.lock();
        let Some(cascade) = guard.as_mut() else { return };
        for pin in &mut cascade.pins {
            if let Some(consumer) = pin.consumer.as_mut().filter(|c| c.id == self.id) {
                consumer.pending = false;
                pin_on(pin.page);
            }
        }
        if let Some(summary) = cascade.summary.as_mut().filter(|c| c.id == self.id) {
            summary.pending = false;
        }
        if cascade.stalled {
            let n = UNEXPLAINED.load(Ordering::Relaxed);
            if n.is_power_of_two() {
                crate::println!("qcom-tlmm-irq: the summary fired with no bound pin active ({n} times); it was masked until now");
            }
        }
        cascade.stalled = false;
        cascade.update_line();
    }
}
impl Drop for Binding {
    fn drop(&mut self) {
        let mut guard = CASCADE.lock();
        let Some(cascade) = guard.as_mut() else { return };
        for pin in &mut cascade.pins {
            if pin.consumer.as_ref().is_some_and(|c| c.id == self.id) {
                pin.consumer = None;
                pin_off(pin.page);
            }
        }
        if cascade.summary.as_ref().is_some_and(|c| c.id == self.id) {
            cascade.summary = None;
        }
        cascade.stalled = false;
        cascade.update_line();
    }
}
