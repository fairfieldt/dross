//! The kernel's TLMM summary cascade (dross/kernel/src/platform/aarch64/qcom_tlmm_irq.rs) on a modelled TLMM and GIC
//! line: the touchscreen's attention pin delivered on its own, phone-buttonsd's bind of the summary keeping its
//! slider pins, a pin turned off at its last close, and a fire nobody explains held masked.
extern crate alloc;
extern crate self as dross_abi;
pub use real_abi::Error;
use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

#[path = "../../../dross/kernel/src/platform/aarch64/qcom_tlmm_irq.rs"]
mod qcom_tlmm_irq;

static WORDS: Mutex<BTreeMap<u64, u32>> = Mutex::new(BTreeMap::new());
static LINE: AtomicBool = AtomicBool::new(false);
static ROUTED: AtomicBool = AtomicBool::new(false);
#[macro_export]
macro_rules! println{($($t:tt)*)=>{std::println!($($t)*)};}
pub mod io {
    pub fn read32(a: u64) -> u32 {
        *super::WORDS.lock().unwrap().get(&a).unwrap_or(&0)
    }
    pub fn write32(a: u64, v: u32) {
        super::WORDS.lock().unwrap().insert(a, v);
    }
}
pub mod ipc {
    pub struct Notification(pub std::sync::atomic::AtomicU64);
    impl Notification {
        pub fn signal(&self, bits: u64) {
            self.0.fetch_or(bits, std::sync::atomic::Ordering::SeqCst);
        }
    }
}
pub mod irq {
    pub fn cascade_route(source: u32) -> Result<(), crate::Error> {
        assert_eq!(source, 240);
        super::ROUTED.store(true, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    }
    pub fn cascade_line(_: u32, on: bool) {
        super::LINE.store(on, std::sync::atomic::Ordering::SeqCst);
    }
}
pub mod mem {
    pub fn map_mmio(base: u64, _: u64) -> u64 {
        base
    }
}

use ipc::Notification;
use qcom_tlmm_irq as cascade;
const ATTENTION: u64 = 0x357d000;
const SLIDER_TOP: u64 = 0x357e000;
const CFG: u64 = 8;
const STATUS: u64 = 0xc;

fn word(a: u64) -> u32 {
    io::read32(a)
}
/// The pin's line asserted with its interrupt on, as the TLMM latches it.
fn assert_pin(page: u64) {
    io::write32(page + STATUS, 1);
}
/// gic.rs's dispatch of the line: masked, EOI, the cascade's demux, unmasked only if it says so.
fn dispatch() -> bool {
    LINE.store(false, Ordering::SeqCst);
    let unmask = cascade::fire();
    if unmask {
        LINE.store(true, Ordering::SeqCst);
    }
    unmask
}
fn notification() -> Arc<Notification> {
    Arc::new(Notification(AtomicU64::new(0)))
}
fn taken(n: &Notification) -> u64 {
    n.0.swap(0, Ordering::SeqCst)
}

#[test]
fn the_attention_pin_and_the_slider_summary_share_the_line() {
    // Before registration the summary is an ordinary GIC source and pin sources don't exist.
    assert!(cascade::bind(240, &notification(), 1).is_none());
    assert!(matches!(cascade::bind(cascade::PIN_SOURCE_BASE + 125, &notification(), 1), Some(Err(Error::NotFound))));
    cascade::register(&[(125, ATTENTION)]).unwrap();
    assert!(ROUTED.load(Ordering::SeqCst));
    assert!(cascade::owns(240) && !cascade::owns(241));
    assert!(matches!(cascade::register(&[(125, ATTENTION)]), Err(Error::Busy)));
    assert!(!LINE.load(Ordering::SeqCst), "off with nobody listening");

    // qcom-touchd set the trigger (level low, apps, raw status) with the interrupt off; binding turns it on.
    io::write32(ATTENTION + CFG, 3 << 5 | 1 << 4);
    io::write32(ATTENTION + STATUS, 1);
    let touch = notification();
    let pin = cascade::bind(cascade::PIN_SOURCE_BASE + 125, &touch, 1).unwrap().unwrap();
    assert_eq!((word(ATTENTION + CFG) & 1, word(ATTENTION + STATUS)), (1, 0), "on, with a stale status cleared");
    assert!(LINE.load(Ordering::SeqCst));
    assert!(matches!(cascade::bind(cascade::PIN_SOURCE_BASE + 125, &notification(), 1), Some(Err(Error::Busy))));
    assert!(matches!(cascade::bind(cascade::PIN_SOURCE_BASE + 124, &notification(), 1), Some(Err(Error::NotFound))));

    // phone-buttonsd binds the summary as before, and qcom_pmic arms the top slider pin.
    let keys = notification();
    let summary = cascade::bind(240, &keys, 1).unwrap().unwrap();
    io::write32(SLIDER_TOP + CFG, 1);

    // A touch: the attention pin alone. Only qcom-touchd hears it; the pin is off until its ack, the line stays on.
    assert_pin(ATTENTION);
    assert!(dispatch());
    assert_eq!((taken(&touch), taken(&keys)), (1, 0));
    assert_eq!(word(ATTENTION + CFG) & 1, 0);
    // Still asserted at the ack (the sensor had more): status cleared and on again, so it fires again.
    pin.ack();
    assert_eq!((word(ATTENTION + CFG) & 1, word(ATTENTION + STATUS)), (1, 0));
    assert_pin(ATTENTION);
    assert!(dispatch());
    assert_eq!(taken(&touch), 1);
    // A second fire before the ack doesn't signal twice.
    dispatch();
    assert_eq!(taken(&touch), 0);
    pin.ack();

    // The slider: buttonsd hears it and the line stays masked until its ack, as a plain binding is.
    assert_pin(SLIDER_TOP);
    assert!(!dispatch());
    assert_eq!((taken(&touch), taken(&keys)), (0, 1));
    io::write32(SLIDER_TOP + STATUS, 0); // qcom_pmic's IRQ_SERVICE clears it
    summary.ack();
    assert!(LINE.load(Ordering::SeqCst));

    // Both at once: each hears its own.
    assert_pin(SLIDER_TOP);
    assert_pin(ATTENTION);
    assert!(!dispatch());
    assert_eq!((taken(&touch), taken(&keys)), (1, 1));
    io::write32(SLIDER_TOP + STATUS, 0);
    pin.ack();
    assert!(!LINE.load(Ordering::SeqCst), "still masked for buttonsd");
    summary.ack();
    assert!(LINE.load(Ordering::SeqCst));

    // qcom-touchd dies with the pin asserted: its last handle closes and the pin is off, so it can't hold the line.
    assert_pin(ATTENTION);
    drop(pin);
    assert_eq!((word(ATTENTION + CFG) & 1, word(ATTENTION + STATUS)), (0, 0));
    assert!(LINE.load(Ordering::SeqCst), "buttonsd still listens");
    // The next run binds again.
    let touch2 = notification();
    let pin2 = cascade::bind(cascade::PIN_SOURCE_BASE + 125, &touch2, 4).unwrap().unwrap();
    assert_pin(ATTENTION);
    assert!(dispatch());
    assert_eq!(taken(&touch2), 4);
    pin2.ack();

    // A fire no bound pin explains is held masked until an ack, not re-enabled into a storm.
    io::write32(ATTENTION + STATUS, 0);
    assert!(!dispatch());
    assert!(!LINE.load(Ordering::SeqCst));
    pin2.ack();
    assert!(LINE.load(Ordering::SeqCst));

    drop(pin2);
    drop(summary);
    assert!(!LINE.load(Ordering::SeqCst), "off with nobody listening");
}
